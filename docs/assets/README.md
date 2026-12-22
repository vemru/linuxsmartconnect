# Screenshot Replacement & Privacy Specification

This directory contains interface preview screenshots used across project documentation.

## Current Screenshot Inventory & Usage

| File | Size | Dimensions | Referenced In | Content Description |
| :--- | :--- | :--- | :--- | :--- |
| `main-page.png` | ~25 KB | 1000×760 | [README.md](../../README.md#camera_flash-interface-preview) | Phone overview: device status, battery level, quick actions, and notifications |
| `apps-page.png` | ~36 KB | 1000×760 | [README.md](../../README.md#camera_flash-interface-preview) | App streaming page: generic AOSP/open-source Android apps launchable on Linux |
| `display-page.png` | ~25 KB | 1000×760 | [README.md](../../README.md#camera_flash-interface-preview) | Cross Control & display streaming: mode cards and phone position diagram |
| `files-page.png` | ~24 KB | 1000×760 | [README.md](../../README.md#camera_flash-interface-preview) | Wireless storage: phone storage mount, PC folder share, generic `/home/user/*` paths |
| `timeline-page.png` | ~20 KB | 1000×760 | [README.md](../../README.md#camera_flash-interface-preview) | Activity timeline: searchable history of files, clipboard, notifications, and sessions |
| `diagnostics-page.png` | ~22 KB | 1000×760 | [README.md](../../README.md#camera_flash-interface-preview) | Connection Doctor: sanitized system, firewall, and network health checks |

---

## Privacy & Sanitization Requirements for New Captures

The original captures contained uncompressed full-resolution bitmaps (22.8 MB total) and exposed personal metadata. Replacement captures must strictly adhere to the following sanitization rules:

1. **Device Identification**:
   - Do **not** show real hardware device names or serials (e.g. use generic labels like `"Motorola Phone"` or `"Android Device"`).
   - Ensure Bluetooth MAC addresses and local IP addresses are either obscured or set to standard test ranges (e.g. `192.168.1.100` / `00:11:22:33:44:55`).

2. **Application List (`apps-page.png`)**:
   - Do **not** display personal, proprietary, or financial applications.
   - Use standard system/AOSP or open-source utility apps:
     - Settings, Files, Calculator, Clock, Calendar, Camera, Gallery, Contacts, Media Player.

3. **Storage & File Paths (`files-page.png`)**:
   - Do **not** display personal usernames or home directory paths (e.g. avoid `/home/<username>/...`).
   - Use generic shared paths such as `/home/user/Shared` or default system folders (`Downloads`, `Documents`, `Music`).
   - Ensure thumbnail previews do not display personal photographs or identifiable documents.

4. **Display & Wallpaper (`display-page.png` & `main-page.png`)**:
   - Use default desktop wallpapers (e.g., standard GNOME/Adwaita background) without personal icons on the desktop.

---

## Technical Specifications & Optimization

- **Max File Size**: Under **300 KB** per image (total directory size < 1.2 MB).
- **Format**: PNG (8-bit color palette or optimized RGBA).
- **Target Dimensions**: Window-cropped captures around 900×700 to 1200×900 px (avoid full 4K screen captures).

### Recommended Optimization Commands

Using `pngquant` (lossy quantizer, ~80% size reduction with imperceptible visual loss):
```bash
pngquant --quality=80-90 --strip --ext .png --force docs/assets/*.png
```

Using `oxipng` (lossless optimization):
```bash
oxipng -o 4 --strip all docs/assets/*.png
```

Verification command:
```bash
ls -lh docs/assets/*.png
# Ensure each file is < 300 KB
```
