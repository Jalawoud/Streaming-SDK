"""GTK 3 front end. All file operations, checks and rollback live in the CLI engine."""
import cairo
import io
from pathlib import Path
import zipfile
import subprocess
import threading

import evergreen
import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("PangoCairo", "1.0")
from gi.repository import Gdk, GdkPixbuf, GLib, Gtk, Pango, PangoCairo


def png(data):
    surface = cairo.ImageSurface.create_from_png(io.BytesIO(data))
    return Gdk.pixbuf_get_from_surface(surface, 0, 0, surface.get_width(), surface.get_height())


def label(text, style="body"):
    widget = Gtk.Label(label=text, xalign=0)
    widget.set_line_wrap(True)
    widget.set_max_width_chars(51)
    widget.get_style_context().add_class(style)
    return widget


def button(title, action, style="secondary"):
    widget = Gtk.Button.new_with_label(title)
    widget.get_style_context().add_class(style)
    widget.connect("clicked", lambda *_: action())
    return widget


class Artwork(Gtk.DrawingArea):
    """Keep the same frame clock and artwork alive across page changes."""
    def __init__(self, setup, icon):
        super().__init__()
        from scene import Scene
        with zipfile.ZipFile(setup.source) as archive:
            self.scene = Scene(png(archive.read("painting.png")) if "painting.png" in archive.namelist()
                               else archive.read("landscape"))
        self.icon = icon
        self.title = setup.product
        self.origin = self.target = self.scene.positions[0]
        self.elapsed = self.started = 0
        self.frame = None
        self.moving = True
        self.connect("draw", self.draw_scene)
        self.connect("unmap", self.paused)
        self.add_tick_callback(self.tick)
        self.set_size_request(300, 470)

    def paused(self, *_):
        self.frame = None

    def tick(self, widget, clock):
        settings = self.get_settings()
        enabled = (settings.get_property("gtk-enable-animations") and
                   "highcontrast" not in settings.get_property("gtk-theme-name").lower())
        if enabled != self.moving:
            self.moving = enabled
            self.queue_draw()
        now = clock.get_frame_time()
        if enabled:
            if self.frame is not None:
                self.elapsed += (now - self.frame) / 1e6
            self.queue_draw()
        self.frame = now
        return True

    def position(self):
        t = min(1, (self.elapsed-self.started) / self.scene.duration)
        return self.origin + (self.target-self.origin)*self.scene.ease(t) if self.moving else self.target

    def advance(self, stage):
        dest = self.scene.positions[stage]
        if dest != self.target:
            self.origin, self.target = self.position(), dest
            self.started = self.elapsed
            self.queue_draw()

    def draw_scene(self, widget, ctx):
        w, h = self.get_allocated_width(), self.get_allocated_height()
        ctx.save()
        self.scene.draw(ctx, w, h, self.elapsed if self.moving else None, self.position())
        ctx.restore()
        small = h < 555
        size = 48 if small else 62
        y = max(20, h*.066)
        ctx.save()
        ctx.translate((w-size)/2, y)
        ctx.scale(size/self.icon.get_width(), size/self.icon.get_height())
        Gdk.cairo_set_source_pixbuf(ctx, self.icon, 0, 0)
        ctx.get_source().set_filter(cairo.FILTER_BEST)
        ctx.paint()
        ctx.restore()
        y += size + 8
        for text, family, pixels, shade in (
            (self.title, "Georgia,Times New Roman,Liberation Serif,DejaVu Serif,serif", 36 if small else 43, self.scene.text),
            (self.scene.subtitle, "Segoe UI,Inter,Noto Sans,sans-serif Semi-Bold", 11.5, self.scene.tag),
        ):
            font = Pango.FontDescription.from_string(family)
            font.set_absolute_size(int(pixels*Pango.SCALE))
            layout = self.create_pango_layout(text)
            layout.set_font_description(font)
            width, height = layout.get_pixel_size()
            ctx.set_source_rgb(*(int(shade[i:i+2], 16)/255 for i in (1, 3, 5)))
            ctx.move_to(round((w-width)/2), round(y))
            PangoCairo.show_layout(ctx, layout)
            y += height + 10


class Wizard:
    busy = False
    def __init__(self, setup, channel=None, bundled=False, desktop=None):
        self.setup = setup
        product = setup.product
        warm = product == "Amaterasu"
        css = Gtk.CssProvider()
        accent, hover = ("#b03924", "#922916") if warm else ("#215bc3", "#163f92")
        css.load_from_data(("""
        window, .panel { background: #f9fafc; }
        label { color: #1d293e; font: 15px 'Inter', 'Noto Sans', sans-serif; }
        .heading { font-size: 34px; font-weight: bold; letter-spacing: -1px; }
        .eyebrow { color: ACCENT; font-size: 12px; font-weight: bold; letter-spacing: 1px; }
        .body { color: #45536a; }
        .small { font-size: 13px; color: #586479; }
        button { background: #edf0f6; box-shadow: none; border: 0; border-radius: 8px;
                 padding: 10px 17px; text-shadow: none; min-height: 22px; }
        button:hover { background: #e0e6ef; }
        button label { font-weight: bold; }
        button.primary, check:checked, progress { background: ACCENT; color: white; }
        button.primary:hover { background: HOVER; }
        button.primary label { color: white; }
        .channel-name { font-size: 16px; font-weight: 700; }
        .warning { font-size: 14px; color: #a3371e; }
        radiobutton.channel { padding: 10px 14px; border: 1px solid #d8dee9; border-radius: 10px; }
        radiobutton.channel:checked { background: alpha(ACCENT, .055); border-color: ACCENT; }
        radiobutton.channel:hover { background: alpha(ACCENT, .08); }
        radio:checked, check:checked { -gtk-icon-source: none; background: ACCENT;
                                        box-shadow: inset 0 0 0 3px white; border: 2px solid ACCENT; }
        button.link { background: transparent; padding-left: 0; padding-right: 0; border: 0; color: ACCENT; }
        button.link label { color: ACCENT; }
        button.link:hover label { text-decoration-line: underline; }
        button.danger { background: transparent; padding-left: 0; padding-right: 6px; }
        button.danger label { color: #b6302a; }
        check { background: #fff; color: #fff; border: 1px solid #8794a7; min-height: 17px;
                min-width: 17px; border-radius: 4px; margin-right: 6px; }
        """).replace("ACCENT", accent).replace("HOVER", hover).replace("#f9fafc", "#fffcf7" if warm else "#f8faff").encode())
        Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), css, 800)
        win = self.window = Gtk.Window(title=product + " Setup")
        win.set_position(Gtk.WindowPosition.CENTER)
        win.connect("delete-event", lambda *_: self.busy)
        win.connect("destroy", lambda *_: Gtk.main_quit())
        icon = png(setup.icon)
        win.set_icon(icon)
        row = Gtk.Box()
        area = Gdk.Display.get_default().get_monitor(0).get_workarea()
        width = min(960, max(750, area.width-32))
        height = min(630, max(470, area.height-64))
        win.set_default_size(width, height)
        self.art = Artwork(setup, icon)
        self.art.set_size_request(round(min(width*.405, height*.85)), 470)
        row.add(self.art)
        def size_art(row, allocation):
            width = round(min(allocation.width*.405, allocation.height*.85))
            if width != self.art.get_size_request().width:
                GLib.idle_add(self.art.set_size_request, width, 470)
        row.connect("size-allocate", size_art)
        self.panel = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=20 if height >= 555 else 12)
        self.panel.set_border_width(42 if width >= 900 else 28)
        self.panel.set_size_request(380, -1)
        row.pack_start(self.panel, True, True, 0)
        win.add(row)
        self.checked = False
        self.bundled_only = bundled
        self.desktop_choice = desktop
        self.successor = None
        try:
            self.setup.channel = channel or evergreen.initial(setup.info, setup.current())
        except Exception as exc:
            self.error(str(exc), False)
            return
        if bundled:
            self.use_bundle()
        else:
            self.channels()

    def channels(self, error=None):
        self.busy = False
        self.checked = False
        app = self.setup
        self.page(app.product + " Setup", "Choose a release channel. Continue checks GitHub for a newer Linux installer.", 0)
        choices = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
        first = None
        def selected(radio, name):
            if radio.get_active():
                app.channel = name
        for name, hint in zip(evergreen.CHANNELS, ("Final releases only", "Final releases and beta builds")):
            radio = Gtk.RadioButton.new_from_widget(first)
            if first is None:
                first = radio
            lines = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
            lines.set_margin_start(10)
            lines.add(label(name, "channel-name"))
            lines.add(label(hint, "small"))
            radio.add(lines)
            radio.get_accessible().set_name(name)
            radio.get_style_context().add_class("channel")
            radio.set_active(app.channel == name)
            radio.connect("toggled", selected, name)
            choices.add(radio)
        self.panel.add(choices)
        if error:
            self.panel.add(label(error[:165], "warning"))
        else:
            self.panel.add(label("For offline setup or maintenance, use the bundled version.", "small"))
        self.actions.add(button("Use bundled version", self.use_bundle, "link"))
        self.choices("Retry" if error else "Continue", self.discover)

    def use_bundle(self):
        try:
            evergreen.bundled(self.setup.info, self.setup.channel)
        except ValueError as exc:
            if self.bundled_only:
                self.error(str(exc), False)
            else:
                self.channels(str(exc))
            return
        self.home()

    def discover(self):
        self.busy = True
        app = self.setup
        stop = threading.Event()
        self.page("Checking for updates", f"Looking for the latest {app.product} installer on {app.channel}.", 0)
        bar = Gtk.ProgressBar()
        status = label("Contacting GitHub…", "small")
        self.panel.add(bar)
        self.panel.add(status)

        def cancel():
            stop.set()
            status.set_text("Cancelling…")
            self.actions.set_sensitive(False)
        self.choices("Cancel", cancel, None)

        def update(value, message):
            if not stop.is_set():
                bar.set_fraction(value)
                status.set_text(message)

        def progress(value, message):
            GLib.idle_add(update, value, message)

        def finish(discovery, path, error):
            self.busy = False
            try:
                if stop.is_set():
                    self.channels()
                elif error:
                    self.channels(error)
                elif path:
                    options = []
                    if self.desktop_choice is not None:
                        options.append("--desktop" if self.desktop_choice else "--no-desktop")
                    child = discovery.launch(path, options)
                    self.window.hide()
                    self.successor = (child, discovery)
                    discovery = None
                    Gtk.main_quit()
                else:
                    self.checked = True
                    self.use_bundle()
            except Exception as exc:
                self.channels(str(exc))
            finally:
                if discovery:
                    discovery.close()

        def work():
            discovery = None
            try:
                discovery = evergreen.Discovery(app, app.channel, stop)
                offer = discovery.find()
                path = discovery.download(offer, progress) if offer else None
                GLib.idle_add(finish, discovery, path, None)
            except Exception as exc:
                message = str(exc) if isinstance(exc, ValueError) else "Couldn't check for updates. Check your connection or use the bundled version."
                GLib.idle_add(finish, discovery, None, message)
        threading.Thread(target=work).start()

    def back(self):
        self.desktop_choice = self.desktop.get_active()
        self.channels()

    def page(self, title, description, stage=1):
        self.art.advance(stage)
        for child in self.panel.get_children():
            self.panel.remove(child)
        info = self.setup.info
        version = info["version"] + ("   /   LOCAL PREVIEW" if info["preview"] else "")
        if stage and self.setup.channel:
            version += "   /   " + self.setup.channel.upper()
        self.panel.add(label(f'LINUX  •  {version}', "eyebrow"))
        heading = label(title, "heading")
        heading.set_margin_top(18)
        self.panel.add(heading)
        self.panel.add(label(description))
        self.actions = Gtk.Box(spacing=10)
        self.panel.pack_end(self.actions, False, False, 0)

    def choices(self, action, callback, back="Cancel", cancel=Gtk.main_quit):
        primary = button(action, callback, "primary")
        self.actions.pack_end(primary, False, False, 0)
        if back:
            self.actions.pack_end(button(back, cancel), False, False, 0)
        self.window.show_all()
        primary.grab_focus()

    def home(self):
        app = self.setup
        try:
            old = app.current()
        except Exception as exc:
            self.error(str(exc), False)
            return
        action = app.action(old)
        self.page(app.product + " Setup", app.info["description"])
        if self.checked:
            self.panel.add(label("No newer installer found. Setup will use the bundled version.", "small"))
        if old:
            self.panel.add(label(f'Installed version {old["version"]}', "small"))
            self.actions.add(button("Remove", self.remove, "danger"))
        else:
            self.panel.add(label("Install for your account and add an application menu entry. No administrator access required."))
            self.actions.add(button("Extract…", self.extract))
        path = label(f"{app.size / 1048576:.1f} MiB   •   {str(app.root).replace(str(Path.home()) + '/', '~/', 1)}", "small")
        path.set_margin_top(0 if self.checked else 12)
        self.panel.add(path)
        self.desktop = Gtk.CheckButton.new_with_label("Create a desktop shortcut")
        self.desktop.set_active(bool(old and old["desktop"]) if self.desktop_choice is None
                                else self.desktop_choice)
        if app.desktop:
            self.panel.add(self.desktop)
        if action == "Newer version installed":
            self.panel.add(label(action))
            self.choices("Close", Gtk.main_quit, None)
        else:
            if self.bundled_only:
                self.choices(action, lambda: self.start("install"))
            else:
                self.choices(action, lambda: self.start("install"), "Back", self.back)

    def remove(self):
        self.page("Remove " + self.setup.product + "?", "This removes application files and shortcuts. Your settings, paired devices and saved data will stay on this computer.")
        self.choices("Remove", lambda: self.start("remove"), "Back", self.home)

    def extract(self):
        dialog = Gtk.FileChooserDialog(title="Choose a parent folder", transient_for=self.window,
                                       action=Gtk.FileChooserAction.SELECT_FOLDER)
        dialog.add_buttons("Cancel", Gtk.ResponseType.CANCEL, "Select", Gtk.ResponseType.OK)
        selection = dialog.run()
        parent = dialog.get_filename()
        dialog.destroy()
        if selection != Gtk.ResponseType.OK or not parent:
            return
        dest = Path(parent) / self.setup.product
        self.page("Extract files", "Create a new folder without shortcuts. Profiles and pairings stay in your account.")
        self.panel.add(label(str(dest), "small"))
        self.choices("Extract", lambda: self.start("extract", dest), "Back", self.home)

    def start(self, mode, folder=None):
        self.busy = True
        desktop = self.desktop.get_active()
        self.page("Working…", "Keep this window open until setup finishes.")
        bar = Gtk.ProgressBar()
        self.panel.add(bar)
        activity = Gtk.DrawingArea()
        activity.set_size_request(-1, 8)
        activity.set_no_show_all(True)
        start = self.art.elapsed
        color = (179, 50, 31) if self.setup.product == "Amaterasu" else (36, 92, 202)
        def pulse(area, ctx):
            width = area.get_allocated_width()
            height = area.get_allocated_height()
            offset = 1.4 * (((self.art.elapsed-start)/1.6) % 1) - .7 if self.art.moving else 0
            gradient = cairo.LinearGradient(offset*width, 0, (1+offset)*width, 0)
            rgb = [c/255 for c in color]
            for stop, alpha in ((0, 0), (.5, 206/255), (1, 0)):
                gradient.add_color_stop_rgba(stop, *rgb, alpha)
            ctx.set_source_rgba(*rgb, .12)
            ctx.paint()
            ctx.set_source(gradient)
            ctx.paint()
        activity.connect("draw", pulse)
        activity.add_tick_callback(lambda area, clock: area.queue_draw() or True)
        self.panel.add(activity)
        status = label("Preparing…", "small")
        self.panel.add(status)
        self.window.show_all()
        def update(value, message):
            checking = value == .85
            bar.set_visible(not checking)
            activity.set_visible(checking)
            bar.set_fraction(value)
            status.set_text(message)

        def progress(value, message):
            GLib.idle_add(update, value, message)
        def work():
            try:
                self.setup.run(mode, desktop, folder, progress)
            except Exception as exc:
                GLib.idle_add(self.error, str(exc))
                return
            GLib.idle_add(self.done, mode, folder)
        threading.Thread(target=work).start()

    def error(self, message, retry=True):
        self.busy = False
        self.page("Setup stopped", message[:480])
        if retry:
            self.choices("Back", self.home, "Close")
        else:
            self.choices("Close", Gtk.main_quit, None)

    def done(self, mode, folder):
        self.busy = False
        if mode == "remove":
            self.page("Removed", "Your profiles and pairings are still available for a future installation.", 2)
            self.choices("Finish", Gtk.main_quit, None)
            return
        def launch():
            try:
                subprocess.Popen([(folder or self.setup.root) / "launch"], start_new_session=True)
            except OSError as exc:
                self.error(str(exc))
                return
            Gtk.main_quit()
        message = ("Open the file named “launch” in " + str(folder) if folder else
                   "Open the app from your applications menu. Run this installer again to repair or remove it.")
        self.page(self.setup.product + " is ready", message, 2)
        self.choices("Open " + self.setup.product, launch, "Finish")


def show(setup, channel=None, bundled=False, desktop=None):
    if not Gtk.init_check()[0]:
        raise RuntimeError("Open setup in Desktop Mode or use --help for terminal options.")
    window = Wizard(setup, channel, bundled, desktop)
    Gtk.main()
    if window.successor:
        child, discovery = window.successor
        try:
            return child.wait()
        finally:
            discovery.close()
