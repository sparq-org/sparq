// Open a link of the app in the system browser.
//
// A `target="_blank"` link does nothing in this shell, because the webview opens no new windows.
// Any script in the webview can invoke this command, and an address can carry data away. So only
// the project's own pages open at once, and the user agrees once to every other site, in a dialog
// that no script can answer (network.rs). The shell itself sends no request: the operating system
// hands the link to the user's browser.

use std::process::{Command, Stdio};

use tauri::{Runtime, State, Url, WebviewWindow};

use crate::network::{dialog, Consent};

/// The website, behind "Help" (gui/app/src/components/workbench/top-bar.tsx).
const WEBSITE: &str = "https://sparq.jeswr.org/";
/// Keep these two in step with gui/app/src/lib/problem-report.ts.
const ISSUE_FORM: &str = "https://github.com/sparq-org/sparq/issues/new?";
const SECURITY_POLICY: &str = "https://github.com/sparq-org/sparq/blob/main/SECURITY.md";
const MAX_URL_LENGTH: usize = 8192;

/// The address to hand over. Only the web, not `file:` or a scheme that starts another program.
fn web_page(address: &str) -> Result<Url, String> {
    let url = Url::parse(address).map_err(|e| format!("{address} is not an address: {e}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("The app does not open {}: links.", url.scheme()));
    }
    if url.as_str().len() > MAX_URL_LENGTH {
        return Err("The address is too long for a link.".to_string());
    }
    Ok(url)
}

fn is_own_page(url: &Url) -> bool {
    let url = url.as_str();
    url == WEBSITE || url == SECURITY_POLICY || url.starts_with(ISSUE_FORM)
}

/// `url` with everything encoded that is neither a letter, a digit nor one of the characters that
/// an address is made of, so that no opener meets a quote, a space or a control character.
fn plain(url: &Url) -> String {
    let mut plain = String::new();
    for byte in url.as_str().bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~:/?#[]@!$&()*+,;=%".contains(&byte) {
            plain.push(char::from(byte));
        } else {
            plain += &format!("%{byte:02X}");
        }
    }
    plain
}

/// The platform's own "open this" program, called directly: no shell reads the URL.
fn opener() -> Command {
    if cfg!(target_os = "windows") {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let mut command = Command::new(format!(r"{root}\System32\rundll32.exe"));
        command.arg("url.dll,FileProtocolHandler");
        command
    } else if cfg!(target_os = "macos") {
        Command::new("/usr/bin/open")
    } else {
        Command::new("xdg-open")
    }
}

/// Open `url` in the system browser, or do nothing if the user does not agree to its site. `Ok`
/// means that the address was handed over, not that a page appeared: the openers do not report
/// that reliably.
#[tauri::command]
pub async fn open_link<R: Runtime>(
    window: WebviewWindow<R>,
    consent: State<'_, Consent>,
    url: String,
) -> Result<(), String> {
    let url = web_page(&url)?;
    if !is_own_page(&url) {
        let (consent, site) = (consent.inner().clone(), url.clone());
        let ask = dialog(window, "Open your browser?", "Open", "Don't open");
        // The dialog blocks its thread until the user answers.
        let asked = tauri::async_runtime::spawn_blocking(move || consent.permit_page(&site, &*ask));
        let agreed = asked
            .await
            .map_err(|e| format!("The question to the user failed: {e}"))??;
        if !agreed {
            return Ok(());
        }
    }
    let mut child = opener()
        .arg(plain(&url))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("No browser could be started: {e}."))?;
    // `xdg-open` may live as long as the browser it started: reap it off the main thread.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_projects_own_pages_open_without_a_question() {
        for own in [
            WEBSITE,
            SECURITY_POLICY,
            &format!("{ISSUE_FORM}template=bug.yml&logs=App+version%3A+0.1.9%0Ax*y"),
        ] {
            assert!(is_own_page(&web_page(own).unwrap()), "{own}");
        }
        for other in [
            "http://sparq.jeswr.org/",
            "https://sparq.jeswr.org/?q=secret",
            "https://sparq.jeswr.org.example.org/",
            "https://github.com/sparq-org/sparq/issues/new",
            "https://github.com.example.org/sparq-org/sparq/issues/new?a=b",
            "https://github.com/sparq-org/sparq/blob/main/SECURITY.md?x",
            "https://github.com/sparq-org/sparq/issues/new/../../../other/issues/new?a=b",
        ] {
            assert!(!is_own_page(&web_page(other).unwrap()), "{other}");
        }
    }

    #[test]
    fn only_addresses_of_web_pages_open() {
        for refused in [
            "",
            "example.org",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ms-settings:privacy",
            &format!("https://example.org/{}", "a".repeat(MAX_URL_LENGTH)),
        ] {
            assert!(web_page(refused).is_err(), "{refused:?}");
        }
    }

    #[test]
    fn the_opener_meets_only_plain_characters() {
        let opened = |address: &str| plain(&web_page(address).unwrap());
        for same in [
            "https://example.org/a_b(c)?d=e&f=%C3%A9#g",
            "http://[::1]:3030/",
        ] {
            assert_eq!(opened(same), same);
        }
        assert_eq!(
            opened("https://example.org/é \" --flag?a=`b`|'c'\\#^{}"),
            "https://example.org/%C3%A9%20%22%20--flag?a=%60b%60%7C%27c%27%5C#%5E%7B%7D"
        );
    }
}
