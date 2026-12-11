# Packaging (Phase 12)

## .deb (implemented)

`scripts/build-deb.sh` builds `dist/oxishell_<version>_<arch>.deb`:
- `Depends` is computed by `dpkg-shlibdeps` from the binaries (GTK 4, libadwaita, VTE-GTK4, glib, libc).
- `Recommends: git`.
- Installs binaries, desktop entry, scalable icon, AppStream metainfo and docs; postinst/postrm only
  refresh desktop and icon caches. Removal deletes every installed file; user data in `~/.config` and
  `~/.local/state` is left alone (standard Debian behaviour; see INSTALL.md to remove it).
- Reproducibility: `cargo build --locked`, `SOURCE_DATE_EPOCH` (commit time when available) for file
  timestamps, and path prefixes remapped so local paths are not embedded. Verified: two clean builds on
  the same machine with the same `SOURCE_DATE_EPOCH` produced byte-identical `.deb` files. Not yet
  verified across different machines/toolchains.

## macOS app and disk image (implemented)

`scripts/build-macos.sh` builds `dist/Oxishell.app` and `dist/oxishell_<version>_macos_<arch>.dmg` on a
Mac with Homebrew (GTK 4, libadwaita, librsvg, `dylibbundler`, `meson`, `ninja`):
- The version comes from Cargo.toml into `Info.plist` (template `data/macos/Info.plist.in`), like the .deb.
- `dylibbundler` copies every non-system library (GTK 4, libadwaita, VTE, GLib, Pango, …) into
  `Contents/Frameworks` and rewrites load paths; the script fails if anything still points into Homebrew.
- `Contents/Resources` holds the GTK runtime data: compiled GSettings schemas, the Adwaita and hicolor
  icon themes, gdk-pixbuf loaders (librsvg for SVG icons) with a cache template whose paths are filled
  in at startup (`platform::macos::setup_bundle_env`), and the fontconfig configuration.
- **VTE without ICU:** by default (`VTE_SOURCE=1`) the script builds VTE 0.84.1 from source (GTK 4 only, no
  ICU, which Homebrew's `vte3` links and which adds about 30 MiB of libraries to the bundle) into
  `target/vte-noicu/<version>-<arch>` and reuses it on later runs; CI caches that directory. It needs Xcode
  16.3 or newer (Apple clang 1700+), `meson` and `ninja`. `VTE_SOURCE=0` bundles Homebrew's `vte3` instead.
  The script fails if any `libicu*` ends up in the bundle with `VTE_SOURCE=1`. Without ICU VTE cannot
  convert legacy (non-UTF-8) charsets; UTF-8 is unaffected.
- **Size trimming:** `oxi` is linked with `-dead_strip_dylibs` (`build.rs`, macOS only) so it does not load
  GTK, libadwaita or VTE, and the script checks that; the unused Adwaita cursor theme is removed from
  `Contents/Resources`. The script prints `size:` lines (removed cursors, the app, `Frameworks`, the DMG, ICU
  avoided). The DMG size against 0.3.0 (38.95 MiB, arm64) is not yet measured.
- Signed ad hoc (required on Apple silicon). Developer ID signing and notarization are sketched in the
  script for when an Apple Developer account exists.
- Homebrew's libraries target the macOS release they were built on, so `LSMinimumSystemVersion` is the
  build machine's major version.

## Homebrew cask and formula (implemented)

Both live in the tap `Ajinkyasp99/homebrew-oxishell`; the release workflow fills in versions and
checksums and pushes them (needs the `HOMEBREW_TAP_TOKEN` secret).
- Cask, `packaging/homebrew/oxishell-cask.rb.in` → `Casks/oxishell.rb`: installs the release's `.dmg`
  (per architecture, checksums from `SHA256SUMS`) as `/Applications/Oxishell.app` and links `oxi`.
  This is the macOS install that shows up in Applications and Launchpad.
- Formula, `packaging/homebrew/oxishell-cli.rb.in` → `Formula/oxishell-cli.rb`: builds from the release's
  source tarball against Homebrew's GTK 4, libadwaita and VTE. Formulas cannot install into
  `/Applications`, so it provides only the `oxishell` and `oxi` binaries. It must not be named `oxishell`:
  brew prefers a formula over a cask of the same name, so `brew install Ajinkyasp99/oxishell/oxishell`
  would build the CLI and no app would appear. The workflow removes 0.3.0's `Formula/oxishell.rb`.

## Releases

One tag builds everything at the Cargo.toml version (`.github/workflows/release.yml`): `scripts/bump-version.sh`,
commit, then push the tag `vX.Y.Z`. The workflow checks the tag against Cargo.toml, builds the Ubuntu .deb and
the macOS .dmg for Apple silicon (`macos-15`), and publishes a single release only
when all of them succeeded, with `SHA256SUMS` over every file. Then it updates the Homebrew cask and formula.
A `vX.Y.Z-rc.N` tag publishes a pre-release the same way, without touching Homebrew.
There is no Intel macOS build: Homebrew ships no Intel macOS bottles for gtk4, libadwaita, vte3,
gtksourceview5 or librsvg, so a `macos-15-intel` job compiled llvm, rust and the Dart SDK from source and
timed out (v1.1.0).

## Flatpak (evaluated, recommended next)

Pros: runs on any distro; GNOME runtime already ships GTK 4 and libadwaita; VTE is a small module to
build in the manifest; Flathub distribution and updates.

Required work and caveats:
- A terminal must run the user's host shell. Inside the sandbox that means spawning through
  `flatpak-spawn --host` (needs `--talk-name=org.freedesktop.Flatpak`), the same approach GNOME Console
  and Ptyxis use. VTE's spawn would be wrapped accordingly.
- `/proc`-based cwd/ports/agent detection only sees sandboxed processes; host processes need the host
  helper or `--filesystem=host` plus `--talk-name`. Git metadata would run `git` on the host.
- Agent hook files live in `~/.claude`, `~/.codex`, ... — needs `--filesystem` permissions for those paths.
- The `oxi` CLI must be callable from host shells: export it via a small host-side wrapper.

Estimate: medium effort; worthwhile once the feature set is stable.

## AppImage (evaluated, not recommended now)

Bundling GTK 4 + libadwaita + VTE produces a large image (~60–90 MB) and GTK 4 AppImages are known to
have theme/input-method issues because GTK modules, icon themes and GSettings schemas must be bundled or
taken from the host inconsistently. Since Flatpak solves the same "any distro" goal with shared
runtimes, AppImage is deferred.

## Other distributions

The code depends only on GTK ≥ 4.14, libadwaita ≥ 1.5 and VTE-GTK4 ≥ 0.76, which Fedora 40+, Arch,
openSUSE Tumbleweed and Debian 13 ship. Native RPM/AUR packaging is straightforward from the same
install layout as the .deb.
