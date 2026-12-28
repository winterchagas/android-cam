# AndroidCam

Two files. That is the whole product:

| File | What it is |
|------|------------|
| **AndroidCam.apk** | Installer for any Android phone (8.0+) |
| **AndroidCam.exe** | App for any Windows 10/11 PC — no Python, no OBS, no .NET install |

Put both on a USB stick, Google Drive, or email. When you travel: install the APK on the phone, run the EXE on the PC.

The packaged copies live in [`dist/`](dist/).

## Phone (new or same)

1. Copy `AndroidCam.apk` onto the phone (Drive, USB, Telegram, etc.).
2. Open the file. If Android blocks it, allow **Install unknown apps** for Files/Chrome, then tap Install.
3. Open **AndroidCam** and grant the camera.
4. Plug into the PC with a **data** USB-C cable.
5. In the app tap **USB tethering** and turn tethering **on**.

## Windows (any PC)

1. Copy `AndroidCam.exe` onto the PC and double-click it.
2. The **first** launch on that PC asks for administrator once, so Windows can register the **AndroidCam** camera. After that, a normal double-click is enough.
3. When the preview shows your phone, open Zoom/Teams/Discord and choose camera **AndroidCam**.

Windows Defender may warn because the exe is not Microsoft-signed. Choose **More info → Run anyway**.

## Build the two files on this machine

```powershell
.\package.ps1
```

That writes:

- `dist\AndroidCam.apk`
- `dist\AndroidCam.exe`
