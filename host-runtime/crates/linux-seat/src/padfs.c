// Per-worker evdev endpoints. There are no kernel input devices, global
// udev notifications or cross-seat dispatch tables. A single FUSE loop owns
// every queue and effect for this mount, including its open readers.
#define _GNU_SOURCE
#define FUSE_USE_VERSION 35
#include <errno.h>
#include <fuse3/fuse.h>
#include <fuse3/fuse_lowlevel.h>
#include <linux/input.h>
#include <linux/hidraw.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

#define COUNT 4
#define Q 256
static const int axes[] = {ABS_X,  ABS_Y,  ABS_Z,     ABS_RX,
                           ABS_RY, ABS_RZ, ABS_HAT0X, ABS_HAT0Y};
static const int keys[] = {BTN_A,    BTN_B,      BTN_X,      BTN_Y,
                           BTN_TL,   BTN_TR,     BTN_SELECT, BTN_START,
                           BTN_MODE, BTN_THUMBL, BTN_THUMBR};

struct reader {
  struct reader *next;
  struct input_event events[Q];
  unsigned head, size;
  int raw;
  uint8_t reports[32][64];
  struct fuse_pollhandle *watch;
  struct ff_rumble_effect motors;
  uint16_t length;
};
struct device {
  uint8_t profile;
  int16_t axis[8];
  uint16_t buttons;
  struct reader *clients, *playing;
  uint64_t until;
  int dirty;
};
struct seat {
  struct device pad[COUNT];
  int count;
  struct hidraw_report_descriptor desc;
  uint8_t features[33][64], lengths[33], latest[64];
};
static struct seat *current(void) { return fuse_get_context()->private_data; }
static int slot(const char *path) {
  if (!strcmp(path, "/.ds5")) return 0;
  return !strncmp(path, "/event", 6) && path[6] >= '0' &&
                 path[6] < '0' + current()->count && !path[7]
             ? path[6] - '0'
             : -1;
}
static int attrs(const char *path, struct stat *st, struct fuse_file_info *fi) {
  memset(st, 0, sizeof(*st));
  st->st_nlink = 1;
  st->st_uid = getuid();
  st->st_gid = getgid();
  if (!strcmp(path, "/"))
    st->st_mode = S_IFDIR | 0700;
  else if (slot(path) >= 0 || !strcmp(path, "/.control"))
    st->st_mode = S_IFREG | 0600;
  else
    return -ENOENT;
  return 0;
}
static int listing(const char *path, void *buf, fuse_fill_dir_t fill, off_t off,
                   struct fuse_file_info *fi, enum fuse_readdir_flags flags) {
  fill(buf, ".", NULL, 0, 0);
  fill(buf, "..", NULL, 0, 0);
  for (int i = 0; i < current()->count; i++) {
    char s[] = "event0";
    s[5] += i;
    fill(buf, s, NULL, 0, 0);
  }
  return 0;
}
static void push(struct reader *, struct timeval, int, int, int);
static int opening(const char *path, struct fuse_file_info *fi) {
  fi->direct_io = 1;
  fi->nonseekable = 1;
  int index = slot(path);
  if (index < 0)
    return !strcmp(path, "/.control") ? 0 : -ENOENT;
  struct reader *r = calloc(1, sizeof(*r));
  if (!r)
    return -ENOMEM;
  struct device *d = &current()->pad[index];
  r->next = d->clients;
  d->clients = r;
  if (!strcmp(path, "/.ds5")) {
    r->raw = 1;
    if (current()->latest[0]) {
      memcpy(r->reports[0], current()->latest, 64);
      r->size = 1;
    }
    fi->fh = (uintptr_t)r;
    return 0;
  }
  // Consumers may open after the client has already moved a stick.
  struct timeval t;
  gettimeofday(&t, NULL);
  for (int i = 0; i < 11; i++)
    if (d->buttons & (1 << i))
      push(r, t, EV_KEY, keys[i], 1);
  for (int i = 0; i < 8; i++)
    if (d->axis[i])
      push(r, t, EV_ABS, axes[i], d->axis[i]);
  if (r->size)
    push(r, t, EV_SYN, SYN_REPORT, 0);
  fi->fh = (uintptr_t)r;
  return 0;
}
static void stop(struct device *d) {
  d->dirty |= d->playing != NULL;
  d->playing = NULL;
}
static int release(const char *path, struct fuse_file_info *fi) {
  int index = slot(path);
  if (index < 0)
    return 0;
  struct device *d = &current()->pad[index];
  struct reader *r = (void *)(uintptr_t)fi->fh;
  if (d->playing == r)
    stop(d);
  for (struct reader **p = &d->clients; *p; p = &(*p)->next) {
    if (*p == r) {
      *p = r->next;
      if (r->watch)
        fuse_pollhandle_destroy(r->watch);
      free(r);
      break;
    }
  }
  return 0;
}
static int watch(const char *path, struct fuse_file_info *fi,
                 struct fuse_pollhandle *ph, unsigned *ready) {
  struct reader *r = (void *)(uintptr_t)fi->fh;
  if (!r) {
    if (ph)
      fuse_pollhandle_destroy(ph);
    return -EINVAL;
  }
  *ready = POLLOUT | (r->size ? POLLIN : 0);
  if (ph) {
    if (r->watch)
      fuse_pollhandle_destroy(r->watch);
    r->watch = ph;
  }
  return 0;
}
static uint64_t millis(void) {
  struct timespec t;
  clock_gettime(CLOCK_MONOTONIC, &t);
  return (uint64_t)t.tv_sec * 1000 + t.tv_nsec / 1000000;
}
static int feedback(char *buf, size_t n) {
  if (n < 6)
    return -EINVAL;
  for (int i = 0; i < current()->count; i++) {
    struct device *d = &current()->pad[i];
    if (d->playing && millis() >= d->until)
      stop(d);
    if (!d->dirty)
      continue;
    uint16_t state[3] = {i, 0, 0};
    if (d->playing) {
      state[1] = d->playing->motors.strong_magnitude;
      state[2] = d->playing->motors.weak_magnitude;
    }
    memcpy(buf, state, sizeof state);
    d->dirty = 0;
    return sizeof state;
  }
  return -EAGAIN;
}
static int get_events(const char *path, char *buf, size_t n, off_t off,
                      struct fuse_file_info *fi) {
  struct reader *r = (void *)(uintptr_t)fi->fh;
  if (!r)
    return feedback(buf, n);
  if (!r->size)
    return -EAGAIN;
  if (r->raw) {
    size_t len = n < 64 ? n : 64;
    memcpy(buf, r->reports[r->head], len);
    r->head = (r->head + 1) % 32;
    r->size--;
    return len;
  }
  size_t bytes = 0;
  while (r->size && n - bytes >= sizeof(struct input_event)) {
    memcpy(buf + bytes, &r->events[r->head], sizeof(struct input_event));
    bytes += sizeof(struct input_event);
    r->head = (r->head + 1) % Q;
    r->size--;
  }
  return bytes ? (int)bytes : -EINVAL;
}
static void push(struct reader *r, struct timeval t, int type, int code,
                 int value) {
  struct input_event *e = &r->events[(r->head + r->size++) % Q];
  *e = (struct input_event){
      .time = t, .type = type, .code = code, .value = value};
}
// Native-endian 16-bit fields: slot, button bitmap, eight evdev axes.
static int snapshot(const char *buf, size_t n) {
  struct seat *seat = current();
  if (n > 64 && n <= HID_MAX_DESCRIPTOR_SIZE + 1 && (uint8_t)buf[0] == 0xfd) {
    seat->desc.size = n - 1;
    memcpy(seat->desc.value, buf + 1, n - 1);
    return n;
  }
  if (n >= 3 && n <= 65 && (uint8_t)buf[0] == 0xfc && (uint8_t)buf[1] <= 32) {
    unsigned id = (uint8_t)buf[1];
    memcpy(seat->features[id], buf + 1, n - 1);
    seat->lengths[id] = n - 1;
    return n;
  }
  if (n == 64 && buf[0] == 1) {
    memcpy(seat->latest, buf, n);
    for (struct reader *r = seat->pad[0].clients; r; r = r->next) {
      if (!r->raw) continue;
      if (r->size == 32) {
        r->head = (r->head + 1) % 32;
        r->size--;
      }
      memcpy(r->reports[(r->head + r->size++) % 32], buf, n);
      if (r->watch) {
        fuse_notify_poll(r->watch);
        fuse_pollhandle_destroy(r->watch);
        r->watch = NULL;
      }
    }
    return n;
  }
  int16_t v[10];
  if (n == 1 && (unsigned char)buf[0] < current()->count) {
    struct device *d = &current()->pad[(unsigned char)buf[0]];
    stop(d);
    d->dirty = 0;
    return 1;
  }
  // A launch mask arrives before applications enumerate devices. Later
  // arrivals select one slot only. No device paths or arbitrary IDs on wire.
  if (n == 2) {
    uint8_t slot = buf[0], profile = buf[1];
    if (slot == 0xff) {
      for (int i = 0; i < current()->count; ++i)
        current()->pad[i].profile = (profile >> i) & 1;
    } else if (slot < current()->count && profile < 4) {
      current()->pad[slot].profile = profile;
    } else return -EINVAL;
    return 2;
  }
  if (n != sizeof v)
    return -EINVAL;
  memcpy(v, buf, n);
  if (v[0] < 0 || v[0] >= current()->count)
    return -EINVAL;
  struct device *d = &current()->pad[v[0]];
  struct timeval t;
  gettimeofday(&t, NULL);
  for (struct reader *r = d->clients; r; r = r->next) {
    if (r->raw) continue;
    int reset = r->size > Q - 21;
    if (reset) {
      r->head = r->size = 0;
      push(r, t, EV_SYN, SYN_DROPPED, 0);
    }
    unsigned before = r->size;
    for (int i = 0; i < 11; i++)
      if (reset || ((v[1] ^ d->buttons) & (1 << i)))
        push(r, t, EV_KEY, keys[i], !!(v[1] & (1 << i)));
    for (int i = 0; i < 8; i++)
      if (reset || d->axis[i] != v[2 + i])
        push(r, t, EV_ABS, axes[i], v[2 + i]);
    if (r->size != before) {
      push(r, t, EV_SYN, SYN_REPORT, 0);
      if (r->watch) {
        fuse_notify_poll(r->watch);
        fuse_pollhandle_destroy(r->watch);
        r->watch = NULL;
      }
    }
  }
  d->buttons = v[1];
  memcpy(d->axis, v + 2, sizeof d->axis);
  return n;
}
static int send_events(const char *path, const char *buf, size_t n, off_t off,
                       struct fuse_file_info *fi) {
  struct reader *r = (void *)(uintptr_t)fi->fh;
  if (!r)
    return snapshot(buf, n);
  if (r->raw) {
    if (n < 48 || buf[0] != 2) return -EINVAL;
    struct device *d = &current()->pad[0];
    if ((buf[1] & 1) || (buf[39] & 4) || !(buf[1] | buf[2] | buf[39])) {
      r->motors.strong_magnitude = (uint8_t)buf[4] * 257;
      r->motors.weak_magnitude = (uint8_t)buf[3] * 257;
      d->playing = r;
      d->until = millis() + 5000;
      d->dirty = 1;
    }
    return n;
  }
  if (n % sizeof(struct input_event) || slot(path) < 0)
    return -EINVAL;
  struct device *d = &current()->pad[slot(path)];
  for (size_t i = 0; i < n; i += sizeof(struct input_event)) {
    struct input_event e;
    memcpy(&e, buf + i, sizeof e);
    if (e.type != EV_FF || e.code == FF_GAIN)
      continue;
    if (e.value > 0) {
      d->playing = r;
      d->until = millis() + (uint64_t)r->length * e.value;
      d->dirty = 1;
    } else if (d->playing == r)
      stop(d);
  }
  return n;
}
static void bit(void *dst, size_t n, int b) {
  if ((size_t)b / 8 < n)
    ((uint8_t *)dst)[b / 8] |= 1 << (b % 8);
}
static int control(const char *path, unsigned int cmd, void *arg,
                   struct fuse_file_info *fi, unsigned flags, void *data) {
  unsigned op = _IOC_NR(cmd), n = _IOC_SIZE(cmd);
  struct reader *r = (void *)(uintptr_t)fi->fh;
  if (r && r->raw) {
    struct seat *seat = current();
    if (!data || _IOC_TYPE(cmd) != 'H') return -ENOTTY;
    if (cmd == HIDIOCGRDESCSIZE) {
      memcpy(data, &seat->desc.size, sizeof(int));
      return 0;
    }
    if (cmd == HIDIOCGRDESC) {
      memcpy(data, &seat->desc, sizeof seat->desc);
      return 0;
    }
    if (cmd == HIDIOCGRAWINFO) {
      struct hidraw_devinfo info = {BUS_USB, 0x054c, 0x0ce6};
      memcpy(data, &info, sizeof info);
      return 0;
    }
    if (n && cmd == HIDIOCGRAWNAME(n)) {
      const char name[] = "DualSense Wireless Controller";
      unsigned len = n < sizeof name ? n : sizeof name;
      memcpy(data, name, len);
      return len;
    }
    if (n && cmd == HIDIOCGFEATURE(n)) {
      unsigned id = *(uint8_t *)data;
      if (id > 32 || !seat->lengths[id]) return -EINVAL;
      unsigned len = n < seat->lengths[id] ? n : seat->lengths[id];
      memcpy(data, seat->features[id], len);
      return len;
    }
    if (n && cmd == HIDIOCSFEATURE(n) && *(uint8_t *)data == 8) return n;
    return -ENOTTY;
  }
  if (_IOC_TYPE(cmd) != 'E'  || slot(path) < 0 || !r)
    return -ENOTTY;
  struct device *d = &current()->pad[slot(path)];
  if (cmd == EVIOCRMFF) {
    if (d->playing == r)
      stop(d);
    return 0;
  }
  if (!data)
    return -ENOTTY;
  if (cmd == EVIOCSFF) {
    struct ff_effect effect;
    memcpy(&effect, data, sizeof effect);
    if (effect.type != FF_RUMBLE)
      return -EINVAL;
    r->motors = effect.u.rumble;
    r->length = effect.replay.length;
    return 0;
  }
  if (_IOC_DIR(cmd) != _IOC_READ)
    return -ENOTTY;
  memset(data, 0, n);
  if (cmd == EVIOCGEFFECTS) {
    *(int *)data = 1;
    return 0;
  }
  static const struct {
    struct input_id id;
    const char *name;
  } profiles[] = {
      {{BUS_USB, 0x045e, 0x028e, 0x0114}, "Microsoft X-Box 360 pad"},
      // Fallback for seats without the native HID interface.
      {{BUS_USB, 0x0f0d, 0x0163, 0x8111}, "Wireless Controller"},
      {{BUS_USB, 0x057e, 0x2009, 0x0111}, "Nintendo Switch Pro Controller"},
      {{BUS_USB, 0x28de, 0x1205, 0x0111}, "Steam Deck Controller"},
  };
  // Both endpoints belong to one controller. A different evdev VID/PID
  // makes winebus publish a second, independently active gamepad.
  int native_ps5 = d == current()->pad && d->profile == 1 && current()->desc.size;
  if (cmd == EVIOCGID) {
    struct input_id id = native_ps5
        ? (struct input_id){BUS_USB, 0x054c, 0x0ce6, 0x8111}
        : profiles[d->profile].id;
    memcpy(data, &id, n);
    return 0;
  }
  if (cmd == EVIOCGVERSION) {
    *(int *)data = EV_VERSION;
    return 0;
  }
  if (op == 6 || op == 7 || op == 8) {
    char name[64];
    if (op == 6)
      snprintf(name, sizeof(name), "%s", native_ps5 ? "DualSense Wireless Controller" : profiles[d->profile].name);
    else
      snprintf(name, sizeof(name), "private/pad%d", slot(path));
    size_t len = strlen(name) + 1;
    if (len > n)
      len = n;
    memcpy(data, name, len);
    return len;
  }
  if (op == 0x20) {
    bit(data, n, EV_KEY);
    bit(data, n, EV_ABS);
    bit(data, n, EV_SYN);
    bit(data, n, EV_FF);
    return n;
  }
  if (op == 0x20 + EV_KEY || op == 0x18) {
    for (int i = 0; i < 11; i++)
      if (op != 0x18 || (d->buttons & (1 << i)))
        bit(data, n, keys[i]);
    return n;
  }
  if (op == 0x20 + EV_ABS) {
    for (int i = 0; i < 8; i++)
      bit(data, n, axes[i]);
    return n;
  }
  if (op == 0x20 + EV_FF) {
    bit(data, n, FF_RUMBLE);
    return n;
  }
  if (op == 9 || (op >= 0x20 && op < 0x40))
    return n;
  for (int i = 0; i < 8; i++)
    if (cmd == EVIOCGABS(axes[i])) {
      struct input_absinfo *a = data;
      int t = i == 2 || i == 5;
      a->minimum = t ? 0 : i >= 6 ? -1 : -32768;
      a->maximum = t ? 255 : i >= 6 ? 1 : 32767;
      a->value = d->axis[i];
      return 0;
    }
  return -ENOTTY;
}
static struct fuse_operations ops = {.getattr = attrs,
                                     .readdir = listing,
                                     .open = opening,
                                     .ioctl = control,
                                     .read = get_events,
                                     .write = send_events,
                                     .release = release,
                                     .poll = watch};

// The control socket lifetime bounds this mount. Never enter a process-wide
// fuse_main() signal handler or chdir the multithreaded host.
int pad_serve(const char *path, int socket, int count) {
  if (count < 1 || count > COUNT)
    return -1;
  struct seat state = {.count = count};
  char *argv[] = {"seat-input", "-o", "auto_unmount,fsname=amaterasu-gamepads"};
  struct fuse_args args = FUSE_ARGS_INIT(3, argv);
  struct fuse *f = fuse_new(&args, &ops, sizeof(ops), &state);
  fuse_opt_free_args(&args);
  if (!f)
    return -1;
  if (fuse_mount(f, path) != 0) {
    fuse_destroy(f);
    return -1;
  }
  struct fuse_session *se = fuse_get_session(f);
  struct pollfd fds[] = {{socket, POLLIN, 0}, {fuse_session_fd(se), POLLIN, 0}};
  int ok = 0;
  if (send(socket, "R", 1, MSG_NOSIGNAL) == 1) {
    struct fuse_buf buf = {0};
    while (!fuse_session_exited(se)) {
      int rc = poll(fds, 2, -1);
      if (rc < 0 && errno == EINTR)
        continue;
      if (rc < 0)
        break;
      if (fds[0].revents) {
        ok = 1;
        break;
      }
      int n = fuse_session_receive_buf(se, &buf);
      if (n == -EINTR)
        continue;
      if (n <= 0)
        break;
      fuse_session_process_buf(se, &buf);
    }
    free(buf.mem);
  }
  fuse_unmount(f);
  fuse_destroy(f);
  for (int i = 0; i < count; i++) {
    while (state.pad[i].clients) {
      struct reader *r = state.pad[i].clients;
      state.pad[i].clients = r->next;
      if (r->watch)
        fuse_pollhandle_destroy(r->watch);
      free(r);
    }
  }
  return ok ? 0 : -1;
}

// Read the published state as an independent evdev consumer.
int seat_pad_probe(int fd) {
  uint8_t buttons[KEY_MAX / 8 + 1] = {0};
  if (ioctl(fd, EVIOCGKEY(sizeof buttons), buttons) < 0 ||
      !(buttons[BTN_A / 8] & (1 << (BTN_A % 8))))
    return 0;
  const int expected[] = {-12345, -25000, 13, 0, 0, 67};
  for (int i = 0; i < 6; i++) {
    struct input_absinfo axis = {0};
    if (ioctl(fd, EVIOCGABS(axes[i]), &axis) < 0 || axis.value != expected[i])
      return 0;
  }
  struct ff_effect effect = {.type = FF_RUMBLE,
                             .id = -1,
                             .replay.length = 1000,
                             .u.rumble = {21034, 4567}};
  if (ioctl(fd, EVIOCSFF, &effect) < 0)
    return 0;
  struct input_event e = {.type = EV_FF, .code = effect.id, .value = 1};
  return write(fd, &e, sizeof e) == sizeof e;
}
