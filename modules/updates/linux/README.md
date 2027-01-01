# Per-user Linux setup

The product packagers supply application files, an offline probe, artwork and a clean runtime tree. Run one executable from Desktop Mode as a normal user. The static entry point reads its own ZIP and checks and unpacks the wizard files into a temporary private cache directory. Setup uses its bundled loader, Python, GTK and Cairo. Tsuki also uses librsvg. Installation verifies all files before replacing the previous copy.

The installed launcher starts a private /usr through unprivileged Bubblewrap. This supplies the required library versions and absolute executable paths without changing the host package manager. Applications retain normal user access. This mount namespace is not an application sandbox. Tsuki still confines its plugin worker separately. The host supplies the kernel, /bin/sh, writable executable storage, namespaces, graphics drivers, audio devices and desktop services. Desktop integration on Wayland needs a working portal. No root or FUSE setup is required.

* Run without arguments for Install, Repair, Upgrade, Extract or Remove.
* Run with `--check` to unpack and smoke-test a disposable copy. Use `--install` with optional `--desktop` or `--no-desktop` for unattended setup. Repeating the same package repairs it. Use `--remove` to remove the managed copy.
* Use `--extract NEW_DIRECTORY` for an independent copy. Start it with `launch`. The applications still use their account profiles.
* The managed location is `$XDG_DATA_HOME/nonary/PRODUCT` with the usual `~/.local/share` default. An installation receipt records the file list, product, version and shortcut choice. The menu file and optional desktop entry are separate. Close the program before changing it.
* Except for the explicitly pinned transition from the prior local previews, a same-version payload conflict, an older installer, a foreign shortcut or unrecognized files in the managed directory block replacement. The desktop launcher shares a lock with setup. File checks and the application probe happen in a fresh tree. Activation uses Linux renameat2 on the same filesystem and reverses the swap on a shortcut error. This does not provide crash recovery across multiple filesystems.
* The archive manifest catches accidental damage. Authenticate the entire installer separately before distribution. Only package trusted builds. The setup program and installed applications run with the user's permissions. No background updater is installed.

## Evergreen setup

Select Stable for final releases or Pre-Release for final and beta releases. Continue checks GitHub for a newer installer. Successful managed installs and upgrades record the selected channel in the installation receipt. Fresh beta bundles default to Pre-Release. Choose Use bundled version for offline setup or maintenance. A beta bundle requires Pre-Release. After a failed check or download you can retry or explicitly use the bundle.

Use `--check-updates` to query without installing. Both `--install` and `--extract NEW_DIRECTORY` check online by default. Supply `--channel Stable` or `--channel Pre-Release` to override the default. A failed online check stops unattended setup. Add `--bundled` to use the embedded version without network access. The payload test `--check` and `--remove` are always offline.

Both products compile the SDK's Windows InstallerUpdates.cs into the Linux NativeAOT selector. Only the Windows registry, Forms frontend and transport are excluded. Linux uses the same Select and Matches methods. The transport requests up to ten pages of 100 GitHub releases, stopping on the first page with an eligible offer or the last page. Metadata is limited to 8 MiB per page. The only allowed asset redirect host is release-assets.githubusercontent.com over HTTPS. Downloading and verification use a private temporary directory under XDG_CACHE_HOME, which must allow execution. The verified successor starts with `--bundled` and the selected channel to avoid another lookup. Setup waits for its exit before deleting the temporary files.

Publish one uploaded asset named `TsukiSetup.run` or `AmaterasuSetup.run` in an immutable release in its matching Nonary repository. GitHub must report the SHA-256 and size, at most 512 MiB. The package must target linux-x64 and match the product, numeric release version and prerelease status. Local preview packages cannot serve as online replacements. The three-part numeric version must increase for every update, including between beta tags and before a final release. A suffix alone does not advance the version. The trust source is GitHub release metadata over HTTPS. The digest does not provide an independent publisher signature. The setup channel does not configure application modules or schedule background updates.

## Building and testing

Prepare the pinned runtime once using a new output directory on an executable filesystem. The package list uses upstream Arch x86-64 archives as build inputs. Target machines do not use pacman. Refresh the lock and audit the included libraries before distribution. For a full build, provide Rust, Cargo, the static C runtime, binutils, Bubblewrap, bsdtar, GdkPixbuf Python bindings and glib-compile-schemas. Build against a baseline appropriate to the oldest CPU and kernel you plan to support. The package collector follows the ELF dependencies and includes explicitly requested dynamically loaded plugins. Update the collector when changing Python, Qt, the launcher or media plugins.

```sh
python3 portable/sysroot.py /path/to/new-sysroot
export runtime_usr=/path/to/new-sysroot/usr
```

For the smaller portable builds, prepare the two per-product libraries alongside the pinned sysroot. This step uses curl, bsdtar, GNU make, GCC, pkg-config, NASM and matching development headers for the pinned release. These include X11, OpenCL, DRM, VA-API, VDPAU, oneVPL, AMF, FFmpeg NVIDIA headers, zlib, dav1d, x264, x265 and SVT-AV1. The script checks the source hashes for FFmpeg, libxml2 and the Vulkan headers. Set CPATH and PATH for any local headers and tools. Keep the builder at the x86-64 CPU baseline.

```sh
python3 portable/compact.py /path/to/new-compact-libs
export compact_libs=/path/to/new-compact-libs
```

Pass `--compact-libs "$compact_libs"` for the smaller build. Omitting it keeps the sysroot's general purpose libraries for comparison. The compact recipe builds FFmpeg 9.1 libavcodec for H.264, HEVC and AV1, including dav1d and hardware decoding. Amaterasu adds the matching host encoders. The scaler, device and Opus libraries come directly from the sysroot. libxml2 uses iconv for character conversion. Tsuki retains ICU for Qt. Review these choices when updating the SDK's codec providers, desktop imports or runtime versions.

Both portable builds use two lossless XZ streams in the executable ZIP. The bootstrap verifies and extracts only the wizard runtime. Installation hashes those cached files again and streams the rest directly into staging in sorted manifest order. The original artwork, icon and metadata remain accessible independently. The XZ decoder is linked into the static bootstrap and ships in the embedded Python runtime. No xz command is needed on the target.

Pass `--runtime-usr "$runtime_usr"` to the product build. Keep the target tree separate from the host /usr. Use each application's `packaging/linux/setup/build.py`. Until these files are in the app's SDK pin, supply `--sdk /path/to/Streaming-SDK` for the packaging tools. This does not change which SDK is compiled into the app. Build on x86-64 Linux with Python 3.11 or newer, the .NET 10 SDK, clang, a linker and zlib development files. NativeAOT uses NuGet packs on the build machine. Users do not need .NET. Choose a fresh output filename.

Run `python3 -B -m unittest test_setup test_evergreen` as a desktop account with desktop-file-utils installed. Run `python3 -IB test_artwork.py TsukiSetup.run AmaterasuSetup.run` to exercise both packaged scenes without a display. The desktop wizard uses GTK frame time and honors its animation preference. Compare the scene inputs against the Windows setup files in each product before publishing.

Run `python3 -IB test_portable.py --root /path/to/minimal-distro-root TsukiSetup.run AmaterasuSetup.run` on a Linux machine with user namespaces. This verifies the archives, validates the static entry points, and runs the embedded application probes offline. The root must have /bin/sh and the mount points described in --help. Follow with GUI checks and a live desktop stream on each supported platform. The packager includes library notices, but a redistributable release still requires license review, corresponding sources where applicable and normal product qualification.

### Codec comparison

Compile `cc -Wall -Wextra portable/test_codecs.c -lavcodec -lavutil -o probe` with matching FFmpeg headers and assertions enabled. Extract each pair of installers into its own parent directory with Tsuki and Amaterasu subdirectories. For each parent, enter that directory and run the following with an absolute probe path.

```sh
mkdir frames
for product in Amaterasu Tsuki; do
    lib="$PWD/$product/runtime/lib"
    "$lib/ld-linux-x86-64.so.2" --inhibit-cache --library-path "$lib" \
        "$probe" "$product" frames >"frames/$product.log"
done
```

Compare both frames directories on the same machine. The probe checks registered hardware configurations, encodes 8-bit and 10-bit intra frames in software and hashes the decoded pixels for both apps. Actual hardware streams still require device tests.
