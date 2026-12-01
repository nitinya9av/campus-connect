#![windows_subsystem = "windows"]

mod config;
mod http;
mod ui;
mod win32;

use std::env;
use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use http::WinHttpClient;
use win32::*;

static WLAN_EVENT_FIRED: AtomicBool = AtomicBool::new(false);

const TASK_NAME: &str = "CURAJ Campus Connect";
const BOOT_TASK_NAME: &str = "CURAJ Campus Connect Boot";
const REG_RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const REG_RUN_NAME: &str = "CURAJ_WiFi_AutoLogin";

struct WlanWatcher {
    handle: HANDLE,
}

impl WlanWatcher {
    fn register(wake_event: HANDLE) -> Option<Self> {
        let mut negotiated: DWORD = 0;
        let mut client_handle: HANDLE = ptr::null_mut();
        let err = unsafe { WlanOpenHandle(2, ptr::null_mut(), &mut negotiated, &mut client_handle) };
        if err != 0 || client_handle.is_null() {
            return None;
        }

        let reg_err = unsafe {
            WlanRegisterNotification(
                client_handle,
                WLAN_NOTIFICATION_SOURCE_ACM,
                TRUE,
                Some(wlan_callback),
                wake_event,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if reg_err != 0 {
            unsafe {
                WlanCloseHandle(client_handle, ptr::null_mut());
            }
            return None;
        }

        Some(Self {
            handle: client_handle,
        })
    }
}

impl Drop for WlanWatcher {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                let _ = WlanRegisterNotification(
                    self.handle,
                    0,
                    TRUE,
                    None,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                );
                WlanCloseHandle(self.handle, ptr::null_mut());
            }
        }
    }
}

struct IpChangeWatcher {
    handle: HANDLE,
}

impl IpChangeWatcher {
    fn register(wake_event: HANDLE) -> Option<Self> {
        let mut notif_handle: HANDLE = ptr::null_mut();
        let status = unsafe {
            NotifyIpInterfaceChange(
                AF_UNSPEC,
                ip_change_callback,
                wake_event,
                0,
                &mut notif_handle,
            )
        };
        if status != 0 || notif_handle.is_null() {
            return None;
        }
        Some(Self {
            handle: notif_handle,
        })
    }
}

impl Drop for IpChangeWatcher {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                CancelMibChangeNotify2(self.handle);
            }
        }
    }
}

unsafe extern "system" fn wlan_callback(data: *mut WlanNotificationData, context: *mut c_void) {
    if data.is_null() || context.is_null() {
        return;
    }
    let code = (*data).notification_code;
    if code == WLAN_NOTIFICATION_ACM_CONNECTION_COMPLETE
        || code == WLAN_NOTIFICATION_ACM_CONNECTION_START
        || code == WLAN_NOTIFICATION_ACM_DISCONNECTED
    {
        WLAN_EVENT_FIRED.store(true, Ordering::Release);
        SetEvent(context);
    }
}

unsafe extern "system" fn ip_change_callback(
    caller_context: *mut c_void,
    _row: *mut c_void,
    _notification_type: DWORD,
) {
    if !caller_context.is_null() {
        // Only wake the loop (helps catch DHCP completion while offline);
        // do not invalidate an already-verified session on noisy IPv6/NIC events.
        SetEvent(caller_context);
    }
}

fn local_timestamp() -> String {
    let mut st: SystemTime = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        st.w_year, st.w_month, st.w_day, st.w_hour, st.w_minute, st.w_second, st.w_milliseconds
    )
}

fn append_log(log_path: Option<&Path>, msg: &str) {
    let Some(path) = log_path else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() > 262_144 {
            let _ = fs::write(path, "");
        }
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} {}", local_timestamp(), msg);
    }
}

fn default_log_path() -> Option<PathBuf> {
    Some(config::config_dir()?.join("daemon.log"))
}

fn run_watch(config_path: Option<&Path>, explicit_log: Option<&Path>) {
    let owned_log = default_log_path();
    let log_path = explicit_log.or(owned_log.as_deref());

    let Some((user, pass)) = config::load_credentials_from(config_path) else {
        append_log(log_path, "watch exited: no credentials found");
        return;
    };
    let Ok(client) = WinHttpClient::new() else {
        append_log(log_path, "watch exited: WinHttpClient::new failed");
        return;
    };
    let Some(wake_event) = WinEvent::new() else {
        return;
    };

    let mut wlan = WlanWatcher::register(wake_event.0);
    let ip = IpChangeWatcher::register(wake_event.0);

    append_log(
        log_path,
        &format!(
            "daemon started (wlan={}, ip={})",
            wlan.is_some(),
            ip.is_some()
        ),
    );

    let boot_window_start = Instant::now();
    let mut session_verified = false;
    let mut last_online_check = Instant::now();
    let mut last_logged_err: Option<String> = None;

    loop {
        if wlan.is_none() {
            wlan = WlanWatcher::register(wake_event.0);
            if wlan.is_some() {
                append_log(log_path, "wlan watcher attached");
            }
        }

        if WLAN_EVENT_FIRED.swap(false, Ordering::AcqRel) {
            session_verified = false;
            last_logged_err = None;
        }

        if !session_verified {
            // Skip slow external HTTPS check on startup/reconnect: probe local NAS
            // and authenticate immediately in a single flow.
            let t0 = Instant::now();
            if let Some(res) = client.try_portal_login_fast(&user, &pass) {
                if res == "SUCCESS" {
                    session_verified = true;
                    last_online_check = Instant::now();
                    last_logged_err = None;
                    append_log(
                        log_path,
                        &format!("login=SUCCESS elapsed_ms={}", t0.elapsed().as_millis()),
                    );
                } else if last_logged_err.as_deref() != Some(res.as_str()) {
                    append_log(
                        log_path,
                        &format!("login={} elapsed_ms={}", res, t0.elapsed().as_millis()),
                    );
                    last_logged_err = Some(res);
                }
            }
        } else if last_online_check.elapsed() >= Duration::from_secs(15) {
            last_online_check = Instant::now();
            if !client.is_online() {
                session_verified = false;
                last_logged_err = None;
                append_log(log_path, "session dropped; re-authenticating");
                let t0 = Instant::now();
                if let Some(res) = client.try_portal_login_fast(&user, &pass) {
                    if res == "SUCCESS" {
                        session_verified = true;
                        last_online_check = Instant::now();
                        append_log(
                            log_path,
                            &format!("reconnect=SUCCESS elapsed_ms={}", t0.elapsed().as_millis()),
                        );
                    } else {
                        append_log(
                            log_path,
                            &format!("reconnect={} elapsed_ms={}", res, t0.elapsed().as_millis()),
                        );
                        last_logged_err = Some(res);
                    }
                }
            }
        }

        // During the first 30s after daemon start (cold boot), poll every 500ms
        // while still offline so Wi-Fi association/DHCP completion is caught quickly
        // even if WlanSvc started after ONSTART.
        let wait_ms = if !session_verified && boot_window_start.elapsed() < Duration::from_secs(30) {
            500
        } else if session_verified {
            let elapsed = last_online_check.elapsed();
            Duration::from_secs(15)
                .saturating_sub(elapsed)
                .as_millis()
                .max(250) as DWORD
        } else {
            15_000
        };
        wake_event.wait(wait_ms);
    }
}

fn installed_exe_path() -> Result<PathBuf, String> {
    let dir = config::config_dir().ok_or_else(|| "APPDATA not set".to_string())?;
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create config dir: {e}"))?;
    let target = dir.join("campus-connect.exe");
    let current = env::current_exe().map_err(|e| format!("Cannot locate current exe: {e}"))?;
    if !current
        .to_string_lossy()
        .eq_ignore_ascii_case(&target.to_string_lossy())
    {
        let _ = fs::copy(&current, &target);
    }
    if target.exists() {
        Ok(target)
    } else {
        Ok(current)
    }
}

fn install_scheduled_task(exe_path: &PathBuf) -> Result<(), String> {
    let tr = format!("\"{}\" --watch", exe_path.display());
    let output = Command::new("schtasks.exe")
        .args([
            "/Create",
            "/TN",
            TASK_NAME,
            "/TR",
            &tr,
            "/SC",
            "ONLOGON",
            "/RL",
            "LIMITED",
            "/F",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to execute schtasks.exe: {e}"))?;

    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "schtasks failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn uninstall_scheduled_task() -> Result<(), String> {
    let output = Command::new("schtasks.exe")
        .args(["/Delete", "/TN", TASK_NAME, "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to execute schtasks.exe: {e}"))?;

    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "schtasks delete: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn install_registry_run(exe_path: &PathBuf) -> Result<(), String> {
    let val = format!("\"{}\" --watch", exe_path.display());
    let output = Command::new("reg.exe")
        .args([
            "add",
            REG_RUN_KEY,
            "/v",
            REG_RUN_NAME,
            "/t",
            "REG_SZ",
            "/d",
            &val,
            "/f",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to execute reg.exe: {e}"))?;

    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "reg add failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn uninstall_registry_run() {
    let _ = Command::new("reg.exe")
        .args(["delete", REG_RUN_KEY, "/v", REG_RUN_NAME, "/f"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
}

pub enum AutoStartMethod {
    ScheduledTask,
    RegistryRun,
    BootTask,
}

pub fn register_from_ui(user: &str, pass: &str) -> Result<AutoStartMethod, String> {
    config::save_credentials(user, pass)?;
    kill_other_daemons();

    let boot_cfg = config::program_data_dir().join("config.json");
    if boot_cfg.exists() && config::save_credentials_to(&boot_cfg, user, pass).is_ok() {
        let _ = Command::new("schtasks.exe")
            .args(["/Run", "/TN", BOOT_TASK_NAME])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        return Ok(AutoStartMethod::BootTask);
    }

    let exe = installed_exe_path()?;
    let method = install_autostart(&exe)?;
    start_background_watch(&exe);
    Ok(method)
}

pub fn unregister_all() -> Result<(), String> {
    let _ = uninstall_boot_task();
    let _ = uninstall_scheduled_task();
    uninstall_registry_run();
    kill_other_daemons();
    let _ = config::delete_credentials();
    Ok(())
}

fn install_autostart(exe_path: &PathBuf) -> Result<AutoStartMethod, String> {
    if install_scheduled_task(exe_path).is_ok() {
        return Ok(AutoStartMethod::ScheduledTask);
    }
    install_registry_run(exe_path)?;
    Ok(AutoStartMethod::RegistryRun)
}

fn start_background_watch(exe_path: &PathBuf) {
    // Use CreateProcessW with bInheritHandles = FALSE so the long-lived --watch
    // child never inherits PowerShell's stdout pipe handle.
    let mut cmd = to_wide(&format!("\"{}\" --watch", exe_path.display()));
    unsafe {
        let mut si: StartupInfoW = std::mem::zeroed();
        si.cb = std::mem::size_of::<StartupInfoW>() as DWORD;
        let mut pi: ProcessInformation = std::mem::zeroed();
        let ok = CreateProcessW(
            ptr::null(),
            cmd.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            FALSE,
            CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP,
            ptr::null(),
            ptr::null(),
            &si,
            &mut pi,
        );
        if ok != FALSE {
            CloseHandle(pi.h_thread);
            CloseHandle(pi.h_process);
        }
    }
}

fn kill_other_daemons() {
    let pid = std::process::id();
    let script = format!(
        "Get-Process -Name campus-connect -ErrorAction SilentlyContinue | Where-Object {{ $_.Id -ne {pid} }} | Stop-Process -Force"
    );
    let _ = Command::new("powershell.exe")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn install_boot_task(user: &str, pass: &str) -> Result<PathBuf, String> {
    let dir = config::program_data_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create {}: {e}", dir.display()))?;

    let target_exe = dir.join("campus-connect.exe");
    let target_cfg = dir.join("config.json");
    let target_log = dir.join("daemon.log");
    let task_xml = dir.join("boot-task.xml");

    let current = env::current_exe().map_err(|e| format!("Cannot locate current exe: {e}"))?;
    if !current
        .to_string_lossy()
        .eq_ignore_ascii_case(&target_exe.to_string_lossy())
    {
        fs::copy(&current, &target_exe)
            .map_err(|e| format!("Failed to copy exe to {}: {e}", target_exe.display()))?;
    }

    config::save_credentials_to(&target_cfg, user, pass)?;

    let args = format!(
        "--watch --config \"{}\" --log \"{}\"",
        target_cfg.display(),
        target_log.display()
    );
    // Use Task Scheduler XML so DisallowStartIfOnBatteries/StopIfGoingOnBatteries are false
    // and ExecutionTimeLimit is unlimited (PT0S).
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <BootTrigger>
      <Enabled>true</Enabled>
    </BootTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>S-1-5-18</UserId>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{}</Command>
      <Arguments>{}</Arguments>
    </Exec>
  </Actions>
</Task>"#,
        xml_escape(&target_exe.display().to_string()),
        xml_escape(&args)
    );
    let mut utf16_bytes = Vec::with_capacity(2 + xml.len() * 2);
    utf16_bytes.extend_from_slice(&[0xFF, 0xFE]);
    for unit in xml.encode_utf16() {
        utf16_bytes.extend_from_slice(&unit.to_le_bytes());
    }
    fs::write(&task_xml, &utf16_bytes).map_err(|e| format!("Failed to write task XML: {e}"))?;

    let output = Command::new("schtasks.exe")
        .args([
            "/Create",
            "/TN",
            BOOT_TASK_NAME,
            "/XML",
            &task_xml.display().to_string(),
            "/F",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to execute schtasks.exe: {e}"))?;

    let _ = fs::remove_file(&task_xml);

    if !output.status.success() {
        return Err(format!(
            "schtasks failed (run PowerShell as Administrator): {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    let run_out = Command::new("schtasks.exe")
        .args(["/Run", "/TN", BOOT_TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to start boot task: {e}"))?;

    if !run_out.status.success() {
        return Err(format!(
            "Boot task created, but immediate start failed: {}",
            String::from_utf8_lossy(&run_out.stderr).trim()
        ));
    }

    Ok(target_log)
}

fn uninstall_boot_task() -> Result<(), String> {
    let _ = Command::new("schtasks.exe")
        .args(["/End", "/TN", BOOT_TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let output = Command::new("schtasks.exe")
        .args(["/Delete", "/TN", BOOT_TASK_NAME, "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to execute schtasks.exe: {e}"))?;

    let cfg = config::program_data_dir().join("config.json");
    if cfg.exists() {
        let _ = fs::remove_file(cfg);
    }

    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "schtasks delete: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn print_help() {
    println!("CURAJ Campus Connect (Pure Rust Win32 GUI + WinHTTP/WLAN Watchdog)");
    println!();
    println!("Usage:");
    println!("  campus-connect.exe                         Launch native Win32 GUI");
    println!("  campus-connect.exe --watch                 Run silent event-driven watchdog");
    println!("  campus-connect.exe --status                Check online/portal/config state & latency");
    println!("  campus-connect.exe --login                 Perform immediate login using saved config");
    println!("  campus-connect.exe --logs                  Print recent daemon connection timestamps");
    println!("  campus-connect.exe --register <u> <p>      Save config, install logon auto-start & watch");
    println!("  campus-connect.exe --unregister            Remove auto-start, stop watch & delete config");
    println!("  campus-connect.exe --install-task          Install ONLOGON Scheduled Task (Admin)");
    println!("  campus-connect.exe --uninstall-task        Remove ONLOGON Scheduled Task (Admin)");
    println!("  campus-connect.exe --install-boot-task     Install SYSTEM ONSTART task (connects before Windows login, Admin)");
    println!("  campus-connect.exe --uninstall-boot-task   Remove SYSTEM ONSTART task (Admin)");
    println!();
    println!("Optional flags: --config <path>  --log <path>");
}

fn extract_flag_value(args: &[String], flag: &str) -> Option<PathBuf> {
    args.windows(2)
        .find(|w| w[0].eq_ignore_ascii_case(flag))
        .map(|w| PathBuf::from(&w[1]))
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let cfg_override = extract_flag_value(&args, "--config");
    let log_override = extract_flag_value(&args, "--log");
    let cmd = args.get(1).map(|s| s.to_ascii_lowercase());

    match cmd.as_deref() {
        None => {
            ui::run_gui();
        }
        Some("--watch") | Some("-w") => {
            run_watch(cfg_override.as_deref(), log_override.as_deref());
        }
        Some(other) => {
            unsafe {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
            let t0 = Instant::now();
            match other {
                "--status" | "-s" => {
                    let has_creds = config::load_credentials_from(cfg_override.as_deref()).is_some();
                    match WinHttpClient::new() {
                        Ok(client) => {
                            let (online, detail) = client.check_online_detail();
                            let portal = if online { false } else { client.is_portal_reachable() };
                            println!(
                                "creds={} online={} ({}) portal_reachable={} elapsed_ms={}",
                                has_creds,
                                online,
                                detail,
                                portal,
                                t0.elapsed().as_millis()
                            );
                        }
                        Err(e) => eprintln!("WinHTTP init error: {e}"),
                    }
                }
                "--login" | "-l" => {
                    let Some((u, p)) = config::load_credentials_from(cfg_override.as_deref()) else {
                        println!("No credentials found in config.json.");
                        return;
                    };
                    match WinHttpClient::new() {
                        Ok(client) => {
                            let res = client.perform_login(&u, &p);
                            println!("Login result ({} ms): {}", t0.elapsed().as_millis(), res);
                        }
                        Err(e) => eprintln!("WinHTTP init error: {e}"),
                    }
                }
                "--logs" => {
                    let pd_log = config::program_data_dir().join("daemon.log");
                    let user_log = default_log_path();
                    let target = log_override
                        .or_else(|| pd_log.exists().then_some(pd_log))
                        .or(user_log);
                    match target.and_then(|p| fs::read_to_string(&p).ok().map(|c| (p, c))) {
                        Some((p, content)) => {
                            println!("--- {} ---", p.display());
                            let lines: Vec<&str> = content.lines().collect();
                            let start = lines.len().saturating_sub(25);
                            for line in &lines[start..] {
                                println!("{line}");
                            }
                        }
                        None => println!("No daemon.log found yet."),
                    }
                }
                "--register" => {
                    if args.len() < 4 {
                        eprintln!("Usage: campus-connect.exe --register <user> <pass>");
                        return;
                    }
                    if let Err(e) = config::save_credentials(&args[2], &args[3]) {
                        eprintln!("{e}");
                        return;
                    }
                    kill_other_daemons();
                    match installed_exe_path().and_then(|exe| {
                        let method = install_autostart(&exe)?;
                        Ok((exe, method))
                    }) {
                        Ok((exe, method)) => {
                            start_background_watch(&exe);
                            match method {
                                AutoStartMethod::ScheduledTask => println!(
                                    "Registered ONLOGON Scheduled Task and started watch ({} ms).",
                                    t0.elapsed().as_millis()
                                ),
                                AutoStartMethod::RegistryRun => println!(
                                    "Registered HKCU Run auto-start (non-admin) and started watch ({} ms). Tip: run --install-boot-task as Administrator to connect BEFORE Windows login.",
                                    t0.elapsed().as_millis()
                                ),
                                AutoStartMethod::BootTask => println!(
                                    "Updated SYSTEM ONSTART task and started watch ({} ms).",
                                    t0.elapsed().as_millis()
                                ),
                            }
                        }
                        Err(e) => eprintln!("Auto-start install failed: {e}"),
                    }
                }
                "--unregister" => {
                    let _ = uninstall_boot_task();
                    let _ = uninstall_scheduled_task();
                    uninstall_registry_run();
                    kill_other_daemons();
                    let _ = config::delete_credentials();
                    println!("Unregistered auto-start, stopped daemon, and deleted credentials.");
                }
                "--install-task" => match installed_exe_path().and_then(|exe| install_scheduled_task(&exe)) {
                    Ok(()) => println!("Installed Scheduled Task '{TASK_NAME}'."),
                    Err(e) => eprintln!("{e}"),
                },
                "--uninstall-task" => match uninstall_scheduled_task() {
                    Ok(()) => println!("Removed Scheduled Task '{TASK_NAME}'."),
                    Err(e) => eprintln!("{e}"),
                },
                "--install-boot-task" => {
                    let Some((u, p)) = config::load_credentials_from(cfg_override.as_deref()) else {
                        eprintln!("No credentials found. Run --register <user> <pass> first.");
                        return;
                    };
                    uninstall_registry_run();
                    let _ = uninstall_scheduled_task();
                    kill_other_daemons();
                    match install_boot_task(&u, &p) {
                        Ok(log_file) => println!(
                            "Installed SYSTEM ONSTART task '{BOOT_TASK_NAME}' and started it. It now connects at boot BEFORE Windows login. Logs: {}",
                            log_file.display()
                        ),
                        Err(e) => eprintln!("{e}"),
                    }
                }
                "--uninstall-boot-task" => {
                    let res = uninstall_boot_task();
                    kill_other_daemons();
                    match res {
                        Ok(()) => println!("Removed SYSTEM ONSTART task '{BOOT_TASK_NAME}'."),
                        Err(e) => eprintln!("{e}"),
                    }
                }
                "--help" | "-h" | "/?" => print_help(),
                _ => {
                    eprintln!("Unknown option: {other}");
                    print_help();
                }
            }
        }
    }
}
