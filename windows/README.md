# CURAJ Campus Connect for Windows

Single-binary (~300 KB) pure-Rust native Windows client (`campus-connect.exe`) combining a raw Win32 dark-mode UI (`user32.dll`, `gdi32.dll`, `dwmapi.dll`) and an event-driven `WinHTTP` + `wlanapi.dll` + `iphlpapi.dll` background daemon with zero external crates.

Install directly via WinGet (`winget install curaj-campus-connect`) or download the portable executable from GitHub Releases.

---

## Features
- **100% Pure Rust, Single `.exe`**: Both the Win32 GUI (`campus-connect.exe`) and silent background daemon (`--watch`) live in one ~300 KB executable (~2 MB idle RAM).
- **Zero Admin Rights (Default)**: Registers in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, or upgrade to pre-login `SYSTEM ONSTART` (`--install-boot-task`) so Wi-Fi connects at boot before you sign into Windows.
- **No WPAD Proxy Stall**: Opens WinHTTP with `WINHTTP_ACCESS_TYPE_NO_PROXY` and `WINHTTP_OPTION_IPV6_FAST_FALLBACK`.
- **Native OS Wi-Fi & IP Events**: Subscribes to `WlanRegisterNotification` (`wlanapi.dll`) and `NotifyIpInterfaceChange` (`iphlpapi.dll`) with a 500 ms fast-check burst during the first 30 seconds after boot.
- **Fast-Path Portal Login**: Skips external HTTPS `generate_204` checks during cold startup/reconnect and authenticates straight against the local LAN NAS/portal (`1.254.254.254` → `122.252.242.93`).
- **HTTPS Captive-Portal Verification**: Steady-state checks query `https://connectivitycheck.gstatic.com/generate_204` to bypass campus Squid port-80 interception.

---

## How to Compile from Source

Requires Rust (`winget install Rustlang.Rustup`):

```powershell
cd windows
cargo build --release
Copy-Item target\release\campus-connect.exe campus-connect.exe -Force
```

---

## Command Line Usage

> **PowerShell tip:** Because `campus-connect.exe` uses the Windows GUI subsystem (`windows_subsystem = "windows"`), running with no args launches the GUI without a console window; pipe CLI commands to `Out-String` in PowerShell to wait for output:

```powershell
# Launch the Win32 GUI
.\campus-connect.exe

# Check current online/portal/config status & latency
.\campus-connect.exe --status | Out-String

# Test immediate one-shot login
.\campus-connect.exe --login | Out-String

# Print recent daemon connection timestamps
.\campus-connect.exe --logs | Out-String

# Register credentials + non-admin HKCU Run auto-start + start watcher
.\campus-connect.exe --register <10_digit_mobile> <password> | Out-String

# (Recommended, Admin PowerShell) Connect at boot BEFORE Windows login
.\campus-connect.exe --install-boot-task | Out-String

# Or install an Admin ONLOGON Scheduled Task instead
.\campus-connect.exe --install-task | Out-String

# Remove boot task (Admin) or remove user auto-start, stop daemon, and delete credentials
.\campus-connect.exe --uninstall-boot-task | Out-String
.\campus-connect.exe --unregister | Out-String
```
