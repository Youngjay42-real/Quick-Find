# Changelog

All notable changes to QuickFind are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [1.0.0] — 2026-11-28

First public release of QuickFind, a Spotlight-style desktop search launcher for Linux.

### Added

- GTK3 search panel with global shortcut (default **Ctrl+Space**)
- Background `quickfindd` daemon with SQLite index (files + apps)
- Case-insensitive search; matching apps ranked above files
- Recents toggle, drag-to-reposition bar (position saved)
- Settings UI for shortcut, theme, indexed folders, and behavior
- Desktop shortcut integration for GNOME, Cinnamon, KDE Plasma, XFCE, and Hyprland
- Portable install script for Debian, Fedora, openSUSE, Arch, Void, and Alpine
- Optional gtk-layer-shell build for wlroots compositors
- Systemd user service with XDG autostart fallback

### Notes

- Content search (file bodies) is not implemented in this version
- GNOME uses a compact dialog window (no layer-shell)

[1.0.0]: ../../releases/tag/v1.0.0
