use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;

use crate::win32::*;

pub const PORTAL_IP: &str = "122.252.242.93";
pub const NAS_IP: &str = "1.254.254.254";
pub const CHECK_URL: &str = "https://connectivitycheck.gstatic.com/generate_204";
pub const PORTAL_LOGIN_PAGE: &str =
    "http://122.252.242.93/userportal/pages/usermedia/curaj/app/campus/ui/login.html";

#[derive(Default)]
struct CookieJar {
    pairs: Vec<(String, String)>,
}

impl CookieJar {
    fn absorb_set_cookie(&mut self, header_val: &str) {
        let first_part = header_val.split(';').next().unwrap_or("").trim();
        if let Some((name, value)) = first_part.split_once('=') {
            let name = name.trim();
            let value = value.trim();
            if name.is_empty() {
                return;
            }
            if let Some(existing) = self.pairs.iter_mut().find(|(k, _)| k == name) {
                existing.1 = value.to_string();
            } else {
                self.pairs.push((name.to_string(), value.to_string()));
            }
        }
    }

    fn header_value(&self) -> Option<String> {
        if self.pairs.is_empty() {
            return None;
        }
        let mut s = String::new();
        for (i, (k, v)) in self.pairs.iter().enumerate() {
            if i > 0 {
                s.push_str("; ");
            }
            s.push_str(k);
            s.push('=');
            s.push_str(v);
        }
        Some(s)
    }
}

pub struct HttpResponse {
    pub status: u32,
    pub body: String,
}

pub struct WinHttpClient {
    session: HttpHandle,
}

impl WinHttpClient {
    pub fn new() -> Result<Self, String> {
        let agent = to_wide(concat!("CURAJ-Campus-Connect/", env!("CARGO_PKG_VERSION")));
        // WINHTTP_ACCESS_TYPE_NO_PROXY skips WPAD auto-proxy discovery completely.
        let h = unsafe {
            WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            )
        };
        if h.is_null() {
            return Err(format!("WinHttpOpen failed: {}", unsafe { GetLastError() }));
        }
        unsafe {
            let fast_fallback: BOOL = TRUE;
            WinHttpSetOption(
                h,
                WINHTTP_OPTION_IPV6_FAST_FALLBACK,
                &fast_fallback as *const BOOL as *const c_void,
                size_of::<BOOL>() as DWORD,
            );
        }
        Ok(Self {
            session: HttpHandle(h),
        })
    }

    fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        timeout_ms: i32,
        allow_redirects: bool,
        cookies: Option<&mut CookieJar>,
    ) -> Result<HttpResponse, String> {
        let (secure, host, port, path) =
            parse_url(url).ok_or_else(|| format!("Invalid URL: {url}"))?;

        let host_w = to_wide(host);
        let conn = unsafe { WinHttpConnect(self.session.0, host_w.as_ptr(), port, 0) };
        if conn.is_null() {
            return Err(format!("WinHttpConnect failed: {}", unsafe { GetLastError() }));
        }
        let conn = HttpHandle(conn);

        let method_w = to_wide(method);
        let path_w = to_wide(path);
        let flags = if secure { WINHTTP_FLAG_SECURE } else { 0 };
        let req = unsafe {
            WinHttpOpenRequest(
                conn.0,
                method_w.as_ptr(),
                path_w.as_ptr(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                flags,
            )
        };
        if req.is_null() {
            return Err(format!("WinHttpOpenRequest failed: {}", unsafe {
                GetLastError()
            }));
        }
        let req = HttpHandle(req);

        unsafe {
            WinHttpSetTimeouts(req.0, timeout_ms, timeout_ms, timeout_ms, timeout_ms);
            if !allow_redirects {
                let policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
                WinHttpSetOption(
                    req.0,
                    WINHTTP_OPTION_REDIRECT_POLICY,
                    &policy as *const DWORD as *const c_void,
                    size_of::<DWORD>() as DWORD,
                );
            }
        }

        let mut header_block = String::new();
        for (k, v) in headers {
            header_block.push_str(k);
            header_block.push_str(": ");
            header_block.push_str(v);
            header_block.push_str("\r\n");
        }
        if let Some(ref jar) = cookies {
            if let Some(cookie_hdr) = jar.header_value() {
                header_block.push_str("Cookie: ");
                header_block.push_str(&cookie_hdr);
                header_block.push_str("\r\n");
            }
        }

        if !header_block.is_empty() {
            let hdr_w = to_wide(&header_block);
            unsafe {
                WinHttpAddRequestHeaders(
                    req.0,
                    hdr_w.as_ptr(),
                    u32::MAX,
                    WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
                );
            }
        }

        let (body_ptr, body_len) = match body {
            Some(b) if !b.is_empty() => (b.as_ptr() as *const c_void, b.len() as DWORD),
            _ => (ptr::null(), 0),
        };

        let sent = unsafe {
            WinHttpSendRequest(
                req.0,
                ptr::null(),
                0,
                body_ptr,
                body_len,
                body_len,
                0,
            )
        };
        if sent == FALSE {
            return Err(format!("WinHttpSendRequest failed: {}", unsafe {
                GetLastError()
            }));
        }

        if unsafe { WinHttpReceiveResponse(req.0, ptr::null_mut()) } == FALSE {
            return Err(format!("WinHttpReceiveResponse failed: {}", unsafe {
                GetLastError()
            }));
        }

        let mut status: DWORD = 0;
        let mut status_len = size_of::<DWORD>() as DWORD;
        let mut idx: DWORD = 0;
        let ok_status = unsafe {
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                ptr::null(),
                &mut status as *mut DWORD as *mut c_void,
                &mut status_len,
                &mut idx,
            )
        };
        if ok_status == FALSE {
            return Err(format!("WinHttpQueryHeaders(status) failed: {}", unsafe {
                GetLastError()
            }));
        }

        if let Some(jar) = cookies {
            collect_set_cookies(req.0, jar);
        }

        let mut raw_body = Vec::new();
        loop {
            let mut avail: DWORD = 0;
            if unsafe { WinHttpQueryDataAvailable(req.0, &mut avail) } == FALSE || avail == 0 {
                break;
            }
            let mut buf = vec![0u8; avail as usize];
            let mut read: DWORD = 0;
            if unsafe {
                WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, avail, &mut read)
            } == FALSE
                || read == 0
            {
                break;
            }
            raw_body.extend_from_slice(&buf[..read as usize]);
        }

        Ok(HttpResponse {
            status,
            body: String::from_utf8_lossy(&raw_body).into_owned(),
        })
    }

    pub fn check_online_detail(&self) -> (bool, String) {
        match self.request("GET", CHECK_URL, &[], None, 4500, false, None) {
            Ok(res) => (res.status == 204, format!("http={}", res.status)),
            Err(e) => (false, e),
        }
    }

    pub fn is_online(&self) -> bool {
        self.check_online_detail().0
    }

    pub fn is_portal_reachable(&self) -> bool {
        let nas_url = format!("http://{NAS_IP}/");
        if let Ok(res) = self.request("GET", &nas_url, &[], None, 800, true, None) {
            if res.status == 200 {
                return true;
            }
        }
        if let Ok(res) = self.request("GET", PORTAL_LOGIN_PAGE, &[], None, 1000, true, None) {
            return res.status == 200;
        }
        false
    }

    /// Fast-path for `--watch`: probes the NAS once and immediately logs in using
    /// the same Step 1 response, skipping the 2-4s HTTPS check on cold startup.
    /// Returns `Some("SUCCESS")` on login, `Some(msg)` on portal error, or `None` if portal unreachable.
    pub fn try_portal_login_fast(&self, user: &str, pass: &str) -> Option<String> {
        let mut cookies = CookieJar::default();
        let nas_url = format!("http://{NAS_IP}/");

        let init_res = self.request("GET", &nas_url, &[], None, 800, true, Some(&mut cookies));
        let portal_ok = match &init_res {
            Ok(r) if r.status == 200 => true,
            _ => self
                .request("GET", PORTAL_LOGIN_PAGE, &[], None, 1000, true, Some(&mut cookies))
                .map(|r| r.status == 200)
                .unwrap_or(false),
        };
        if !portal_ok {
            return None;
        }

        Some(self.finish_login(user, pass, init_res.ok(), cookies))
    }

    pub fn perform_login(&self, user: &str, pass: &str) -> String {
        let mut cookies = CookieJar::default();
        let nas_url = format!("http://{NAS_IP}/");
        let init_res = self
            .request("GET", &nas_url, &[], None, 1200, true, Some(&mut cookies))
            .ok();
        self.finish_login(user, pass, init_res, cookies)
    }

    fn finish_login(
        &self,
        user: &str,
        pass: &str,
        init_res: Option<HttpResponse>,
        mut cookies: CookieJar,
    ) -> String {
        let nas_url = format!("http://{NAS_IP}/");

        // Step 1b: Follow portal challenge URL from NAS HTML if present
        if let Some(res) = init_res {
            if let Some(idx) = res.body.find("URL=http://") {
                let rest = &res.body[idx + 4..];
                if let Some(end_idx) = rest.find('"') {
                    let portal_url = &rest[..end_idx];
                    let _ = self.request(
                        "GET",
                        portal_url,
                        &[],
                        None,
                        1200,
                        true,
                        Some(&mut cookies),
                    );
                }
            }
        }

        // Step 2: Post credentials to userportal endpoint
        let post_data = format!(
            "username={}&password={}&phone=0&type=2&jsonresponse=1",
            percent_encode(user),
            percent_encode(pass)
        );
        let login_url = format!("http://{PORTAL_IP}/userportal/newlogin.do");
        let headers = [
            (
                "Content-Type",
                "application/x-www-form-urlencoded; charset=UTF-8",
            ),
            ("X-Requested-With", "XMLHttpRequest"),
            ("Referer", PORTAL_LOGIN_PAGE),
        ];

        let response = match self.request(
            "POST",
            &login_url,
            &headers,
            Some(post_data.as_bytes()),
            2500,
            true,
            Some(&mut cookies),
        ) {
            Ok(r) => r.body,
            Err(e) => return format!("ERROR: {e}"),
        };

        // Step 3: Trigger NAS controller handshake if redirect_to_nas
        if response.contains("redirect_to_nas") {
            let _ = self.request("GET", &nas_url, &[], None, 1200, true, Some(&mut cookies));
        }

        if response.contains("redirect_to_nas")
            || response.contains("success_net")
            || response.contains("\"errorKey\":\"success\"")
        {
            return "SUCCESS".to_string();
        }

        if self.is_online() {
            return "SUCCESS".to_string();
        }

        if response.contains("Session already running") {
            if self.is_online() {
                return "SUCCESS".to_string();
            }
            return "Session already active on another port. Re-authenticating...".to_string();
        }

        if response.contains("Invalid")
            || response.contains("Incorrect")
            || response.contains("fail")
        {
            return "Invalid Mobile Number or Password.".to_string();
        }

        format!(
            "Gateway responded ({}). Verifying connection...",
            response.trim()
        )
    }
}

fn collect_set_cookies(h_request: HINTERNET, jar: &mut CookieJar) {
    let mut cookie_idx: DWORD = 0;
    loop {
        let mut byte_len: DWORD = 0;
        let ok = unsafe {
            WinHttpQueryHeaders(
                h_request,
                WINHTTP_QUERY_SET_COOKIE,
                ptr::null(),
                ptr::null_mut(),
                &mut byte_len,
                &mut cookie_idx,
            )
        };
        if ok == FALSE && unsafe { GetLastError() } == ERROR_INSUFFICIENT_BUFFER && byte_len > 0 {
            let mut wbuf = vec![0u16; (byte_len as usize / 2) + 1];
            let ok2 = unsafe {
                WinHttpQueryHeaders(
                    h_request,
                    WINHTTP_QUERY_SET_COOKIE,
                    ptr::null(),
                    wbuf.as_mut_ptr() as *mut c_void,
                    &mut byte_len,
                    &mut cookie_idx,
                )
            };
            if ok2 != FALSE {
                let len_u16 = (byte_len as usize) / 2;
                let s = String::from_utf16_lossy(&wbuf[..len_u16]);
                jar.absorb_set_cookie(s.trim_end_matches('\0'));
                continue;
            }
        }
        break;
    }
}

fn parse_url(url: &str) -> Option<(bool, &str, u16, &str)> {
    let (secure, rest, default_port) = if let Some(r) = url.strip_prefix("http://") {
        (false, r, 80)
    } else if let Some(r) = url.strip_prefix("https://") {
        (true, r, 443)
    } else {
        return None;
    };

    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };

    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok()?),
        None => (authority, default_port),
    };

    Some((secure, host, port, path))
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push('%');
                out.push(hex_char(b >> 4));
                out.push(hex_char(b & 0x0F));
            }
        }
    }
    out
}

fn hex_char(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'A' + (n - 10)) as char,
        _ => '0',
    }
}
