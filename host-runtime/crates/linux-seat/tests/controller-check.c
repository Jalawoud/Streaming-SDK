// Runs only inside the disposable controller test namespace.
#include <SDL2/SDL.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
#include <fcntl.h>
#include <linux/hidraw.h>
#include <sys/ioctl.h>

int main(int argc, char **argv) {
  if (argc != 2 || access("/dev/uinput", F_OK) == 0 ||
      access("/dev/uhid", F_OK) == 0)
    return 10;
  int sign = atoi(argv[1]);
  if (SDL_Init(SDL_INIT_GAMECONTROLLER) || SDL_NumJoysticks() != 1)
    return 11;
  SDL_GameController *c = SDL_GameControllerOpen(0);
  if (!c || SDL_GameControllerGetAxis(c, SDL_CONTROLLER_AXIS_LEFTX) != 0)
    return 12;
  SDL_Joystick *joy = SDL_GameControllerGetJoystick(c);
  if (sign > 0 && SDL_GameControllerGetType(c) != SDL_CONTROLLER_TYPE_PS5)
    return 19;
  if (SDL_JoystickGetVendor(joy) != (sign > 0 ? 0x054c : 0x045e) ||
      SDL_JoystickGetProduct(joy) != (sign > 0 ? 0x0ce6 : 0x028e))
    return 17;
  int raw = open("/dev/hidraw240", O_RDONLY | O_NONBLOCK);
  if ((sign > 0) != (raw >= 0)) return 20;
  if (raw >= 0) {
    int size = 0;
    if (ioctl(raw, HIDIOCGRDESCSIZE, &size) || size < 64) return 21;
  }
  puts("ready");
  fflush(stdout);
  for (int i = 0; i < 500; i++) {
    SDL_GameControllerUpdate();
    int axis = SDL_GameControllerGetAxis(c, SDL_CONTROLLER_AXIS_LEFTX);
    if (axis * sign < 0)
      return 13;
    if (axis * sign > 15000 &&
        SDL_GameControllerGetButton(c, SDL_CONTROLLER_BUTTON_A)) {
      int rx = SDL_GameControllerGetAxis(c, SDL_CONTROLLER_AXIS_RIGHTX);
      int ry = SDL_GameControllerGetAxis(c, SDL_CONTROLLER_AXIS_RIGHTY);
      fprintf(stderr, "SDL %s lx=%d rx=%d ry=%d\n",SDL_GameControllerName(c),axis,rx,ry);
      if (abs(rx - sign * 6000) > 2 || abs(ry - sign * 3000) > 2)
        return 18;
      if (SDL_GameControllerRumble(c, sign > 0 ? 47001 : 21003,
                                   sign > 0 ? 11005 : 53007, 5000)) {
        fprintf(stderr, "SDL rumble: %s\n", SDL_GetError());
        return 14;
      }
      if (raw >= 0) {
        unsigned char report[64];
        int seen = 0;
        while (read(raw, report, sizeof report) == 64)
          if (report[0] == 1 && (report[8] & 32) && (report[10] & 2) && !(report[33] & 128) && report[34] == 127 && report[35] == 7) seen = 1;
        if (!seen) return 22;
        close(raw);
      }
      puts("moving");
      fflush(stdout);
      for (int j = 0; j < 500; j++) {
        SDL_GameControllerUpdate();
        if (!SDL_GameControllerGetAxis(c, SDL_CONTROLLER_AXIS_LEFTX) &&
            !SDL_GameControllerGetButton(c, SDL_CONTROLLER_BUTTON_A)) {
          SDL_GameControllerClose(c);
          SDL_Quit();
          return 0;
        }
        SDL_Delay(10);
      }
      return 15;
    }
    SDL_Delay(10);
  }
  return 16;
}
