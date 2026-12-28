/// Structured mailing list patch email formatted into mboxrd for `git am`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchEmail {
    pub from_name: String,
    pub from_addr: String,
    pub subject: String,
    pub message_id: String,
    pub sent_at: i64,
    pub body_text: String,
}

/// Source of mailing list patches applied inside a detached worktree.
#[derive(Debug, Clone)]
pub enum MailPatchSource {
    /// Ordered patch messages reconstructed from stored `mail_messages`.
    Messages(Vec<PatchEmail>),
    /// Raw mbox/mboxrd byte stream ready for `git am --patch-format=mboxrd`.
    Mbox(Vec<u8>),
}

/// Formats an ordered slice of [`PatchEmail`] messages into an mboxrd stream
/// suitable for `git am --patch-format=mboxrd`.
///
/// Header values strip CR/LF bytes to prevent header injection, and body lines
/// matching `>*From ` are escaped per mboxrd rules so literal `From ` lines
/// never split a message prematurely.
pub fn format_messages_as_mboxrd(messages: &[PatchEmail]) -> Vec<u8> {
    let mut out = String::new();
    for msg in messages {
        let from_header = format_from_header(&msg.from_name, &msg.from_addr);
        let subject = sanitize_header_value(&msg.subject);
        let message_id = format_message_id(&msg.message_id);
        let date = format_rfc2822_utc(msg.sent_at);

        out.push_str("From coranto@localhost Mon Sep 17 00:00:00 2001\n");
        out.push_str(&format!("From: {from_header}\n"));
        out.push_str(&format!("Date: {date}\n"));
        out.push_str(&format!("Subject: {subject}\n"));
        if !message_id.is_empty() {
            out.push_str(&format!("Message-ID: {message_id}\n"));
        }
        out.push('\n');

        let normalized_body = msg.body_text.replace("\r\n", "\n");
        for line in normalized_body.split(['\n', '\r']) {
            if needs_mboxrd_escape(line) {
                out.push('>');
            }
            out.push_str(line);
            out.push('\n');
        }
        if !out.ends_with("\n\n") {
            out.push('\n');
        }
    }
    out.into_bytes()
}

fn format_from_header(name: &str, addr: &str) -> String {
    let clean_name = sanitize_header_value(name);
    let clean_addr = sanitize_email_addr(addr);
    let addr_part = if clean_addr.is_empty() {
        "coranto@localhost".to_owned()
    } else {
        clean_addr
    };
    if clean_name.is_empty() {
        format!("<{addr_part}>")
    } else if clean_name.contains(['"', ',', '<', '>', ';', ':']) {
        let escaped = clean_name.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\" <{addr_part}>")
    } else {
        format!("{clean_name} <{addr_part}>")
    }
}

fn sanitize_email_addr(raw: &str) -> String {
    raw.chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '\0' | '<' | '>' | '"' | ',' | ';'))
        .collect::<String>()
        .trim()
        .to_owned()
}

fn format_message_id(raw: &str) -> String {
    let clean = sanitize_header_value(raw);
    if clean.is_empty() {
        return String::new();
    }
    if clean.starts_with('<') && clean.ends_with('>') {
        clean
    } else {
        format!("<{clean}>")
    }
}

fn sanitize_header_value(raw: &str) -> String {
    raw.chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '\0'))
        .collect::<String>()
        .trim()
        .to_owned()
}

fn needs_mboxrd_escape(line: &str) -> bool {
    let trimmed = line.trim_start_matches('>');
    trimmed.starts_with("From ")
}

/// Formats a Unix timestamp (seconds) as an RFC 2822 UTC date string using
/// Howard Hinnant's civil-from-days algorithm (zero external date crates).
pub fn format_rfc2822_utc(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let secs_of_day = unix_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    // 1970-01-01 was Thursday (index 4 where 0 = Sun).
    let weekday = match (days + 4).rem_euclid(7) {
        0 => "Sun",
        1 => "Mon",
        2 => "Tue",
        3 => "Wed",
        4 => "Thu",
        5 => "Fri",
        _ => "Sat",
    };

    let (year, month, day) = civil_from_days(days);
    let month_name = match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        _ => "Dec",
    };
    format!("{weekday}, {day:02} {month_name} {year:04} {hour:02}:{minute:02}:{second:02} +0000")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_mboxrd_escaping_and_rfc2822_epoch() {
        assert_eq!(format_rfc2822_utc(0), "Thu, 01 Jan 1970 00:00:00 +0000");
        assert_eq!(
            format_rfc2822_utc(1_700_000_000),
            "Tue, 14 Nov 2023 22:13:20 +0000"
        );

        let mbox = format_messages_as_mboxrd(&[PatchEmail {
            from_name: "Ada Lovelace".to_owned(),
            from_addr: "ada@example.org".to_owned(),
            subject: "[PATCH 1/1] test\r\nInjected: bad".to_owned(),
            message_id: "p1@example.org".to_owned(),
            sent_at: 0,
            body_text: "From literal line\n>From quoted line\nhello".to_owned(),
        }]);
        let text = String::from_utf8(mbox).expect("utf8");
        assert!(text.contains("From: Ada Lovelace <ada@example.org>\n"));
        assert!(text.contains("Date: Thu, 01 Jan 1970 00:00:00 +0000\n"));
        assert!(text.contains("Message-ID: <p1@example.org>\n"));
        assert!(!text.contains("\nInjected: bad"));
        assert!(text.contains("\n>From literal line\n"));
        assert!(text.contains("\n>>From quoted line\n"));

        // Sanitize angle brackets from `from_addr` and normalize bare `\r`.
        let mbox2 = format_messages_as_mboxrd(&[PatchEmail {
            from_name: "Grace".to_owned(),
            from_addr: "<grace@example.org>, evil@bad\r\nX: y".to_owned(),
            subject: "[PATCH] cr".to_owned(),
            message_id: "".to_owned(),
            sent_at: 0,
            body_text: "line1\rline2\r\nFrom bare".to_owned(),
        }]);
        let text2 = String::from_utf8(mbox2).expect("utf8");
        assert!(text2.contains("From: Grace <grace@example.org evil@badX: y>\n"));
        assert!(!text2.contains('\r'));
        assert!(text2.contains("\nline1\nline2\n>From bare\n"));
    }
}
