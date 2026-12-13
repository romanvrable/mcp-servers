/// Escape a string for safe interpolation inside an AppleScript double-quoted literal.
pub fn escape_applescript_string(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            '\0' => {}
            other => out.push(other),
        }
    }
    out
}

pub fn build_send_file_script(file_path: &str, recipient: &str, group_chat: bool) -> String {
    let safe_path = escape_applescript_string(file_path);
    let safe_recipient = escape_applescript_string(recipient);
    if group_chat {
        format!(
            r#"tell application "Messages" to send (read (POSIX file "{safe_path}") as «class utf8») to chat "{safe_recipient}""#
        )
    } else {
        format!(
            r#"tell application "Messages" to send (read (POSIX file "{safe_path}") as «class utf8») to participant "{safe_recipient}" of (1st service whose service type = iMessage)"#
        )
    }
}

pub fn build_send_direct_script(recipient: &str, message: &str, group_chat: bool) -> String {
    let safe_message = escape_applescript_string(message);
    let safe_recipient = escape_applescript_string(recipient);

    if group_chat {
        return format!(
            r#"tell application "Messages"
    try
        set targetChat to chat "{safe_recipient}"
        send "{safe_message}" to targetChat
        delay 1
        return "success"
    on error errMsg
        return "error:" & errMsg
    end try
end tell"#
        );
    }

    format!(
        r#"tell application "Messages"
    try
        set targetService to 1st service whose service type = iMessage
        try
            set targetBuddy to participant "{safe_recipient}" of targetService
            send "{safe_message}" to targetBuddy
            delay 2
            return "success:iMessage"
        on error iMessageErr
            try
                if "{safe_recipient}" contains "0" or "{safe_recipient}" contains "1" or "{safe_recipient}" contains "2" or "{safe_recipient}" contains "3" or "{safe_recipient}" contains "4" or "{safe_recipient}" contains "5" or "{safe_recipient}" contains "6" or "{safe_recipient}" contains "7" or "{safe_recipient}" contains "8" or "{safe_recipient}" contains "9" then
                    set smsService to first account whose service type = SMS and enabled is true
                    send "{safe_message}" to participant "{safe_recipient}" of smsService
                    delay 2
                    return "success:SMS"
                else
                    return "error:iMessage failed and SMS not available for email addresses - " & iMessageErr
                end if
            on error smsErr
                return "error:Both iMessage and SMS failed - iMessage: " & iMessageErr & " SMS: " & smsErr
            end try
        end try
    on error generalErr
        return "error:" & generalErr
    end try
end tell"#
    )
}

pub fn run_applescript(script: &str) -> Result<String, String> {
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", script])
            .output()
            .map_err(|err| format!("Failed to invoke osascript: {err}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("Error: {}", stderr.trim()));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = script;
        Err("Sending messages via AppleScript requires macOS (/usr/bin/osascript)".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_backslashes_quotes_and_newlines_in_correct_order() {
        assert_eq!(
            escape_applescript_string(r#"Say "hi\" now"#),
            r#"Say \"hi\\\" now"#
        );
        assert_eq!(escape_applescript_string("line1\nline2"), r"line1\nline2");
        assert_eq!(escape_applescript_string("a\0b"), "ab");
    }

    #[test]
    fn builds_escaped_file_and_direct_scripts() {
        let file_script = build_send_file_script("/tmp/msg.txt", "+15551234567", false);
        assert!(file_script.contains("participant \"+15551234567\""));
        assert!(file_script.contains("POSIX file \"/tmp/msg.txt\""));

        let group_script = build_send_direct_script("chat12345", "Hello \"team\"", true);
        assert!(group_script.contains("chat \"chat12345\""));
        assert!(group_script.contains(r#"send "Hello \"team\"" to targetChat"#));
    }
}
