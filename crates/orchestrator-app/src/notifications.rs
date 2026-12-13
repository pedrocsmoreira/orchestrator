/// Dispatches a native OS notification asynchronously without blocking the UI thread.
pub fn send_native_notification(title: String, subtitle: Option<String>, body: String) {
    std::thread::spawn(move || {
        #[cfg(target_os = "macos")]
        {
            let script = build_macos_notification_script(&title, subtitle.as_deref(), &body);
            let _ = std::process::Command::new("osascript")
                .arg("-e")
                .arg(script)
                .status();
        }

        #[cfg(target_os = "linux")]
        {
            let summary = match subtitle {
                Some(sub) if !sub.trim().is_empty() => format!("{title} — {sub}"),
                _ => title,
            };
            let _ = std::process::Command::new("notify-send")
                .arg(summary)
                .arg(body)
                .status();
        }

        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = (title, subtitle, body);
        }
    });
}

#[cfg(any(target_os = "macos", test))]
fn escape_applescript_string(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' | '\r' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(any(target_os = "macos", test))]
fn build_macos_notification_script(title: &str, subtitle: Option<&str>, body: &str) -> String {
    let escaped_title = escape_applescript_string(title);
    let escaped_body = escape_applescript_string(body);
    match subtitle.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sub) => {
            let escaped_sub = escape_applescript_string(sub);
            format!(
                "display notification \"{escaped_body}\" with title \"{escaped_title}\" subtitle \"{escaped_sub}\""
            )
        }
        None => {
            format!("display notification \"{escaped_body}\" with title \"{escaped_title}\"")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applescript_notification_escapes_quotes_backslashes_and_newlines() {
        let script = build_macos_notification_script(
            "Orchestrator",
            Some("Agent \"Auth\""),
            "Edit src\\lib.rs\nneeds approval",
        );
        assert_eq!(
            script,
            "display notification \"Edit src\\\\lib.rs needs approval\" with title \"Orchestrator\" subtitle \"Agent \\\"Auth\\\"\""
        );
    }
}
