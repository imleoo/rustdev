//! 登录标识：手机号（规范化为 E.164）或邮箱（小写）。
//!
//! 规范化后的字符串是账号的唯一键：`13800138000`、`+86 138 0013 8000`、`+8613800138000` 是同一个账号；
//! `Foo@Example.com` 与 `foo@example.com` 是同一个账号。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Phone,
    Email,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contact {
    pub kind: Kind,
    /// 规范形式：`+8613800138000` 或 `foo@example.com`
    pub canonical: String,
    /// 用于显示的掩码形式
    pub masked: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    InvalidPhone,
    InvalidEmail,
    CountryNotAllowed,
}

/// 含 `@` 视为邮箱，否则视为手机号。`allowed_cc` 是允许的国家码（如 `["86", "1"]`），只约束手机号。
pub fn parse(input: &str, allowed_cc: &[String]) -> Result<Contact, ParseError> {
    let s = input.trim();
    if s.contains('@') {
        parse_email(s)
    } else {
        parse_phone(s, allowed_cc)
    }
}

fn parse_email(s: &str) -> Result<Contact, ParseError> {
    let bad = Err(ParseError::InvalidEmail);
    let s = s.to_ascii_lowercase();
    if s.len() > 254 || !s.is_ascii() {
        return bad;
    }
    let mut it = s.split('@');
    let (Some(local), Some(domain), None) = (it.next(), it.next(), it.next()) else {
        return bad;
    };
    let local_ok = (1..=64).contains(&local.len())
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._%+-".contains(&b));
    let labels: Vec<&str> = domain.split('.').collect();
    let domain_ok = labels.len() >= 2
        && labels.iter().all(|l| {
            (1..=63).contains(&l.len())
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && labels
            .last()
            .is_some_and(|t| t.len() >= 2 && t.bytes().all(|b| b.is_ascii_alphabetic()));
    if !local_ok || !domain_ok {
        return bad;
    }
    let first = &local[..1];
    Ok(Contact {
        kind: Kind::Email,
        masked: format!("{first}***@{domain}"),
        canonical: s,
    })
}

fn parse_phone(s: &str, allowed_cc: &[String]) -> Result<Contact, ParseError> {
    let bad = Err(ParseError::InvalidPhone);
    let (plus, rest) = match s.strip_prefix('+') {
        Some(r) => (true, r),
        None => (false, s),
    };
    let mut digits = String::new();
    for c in rest.chars() {
        match c {
            '0'..='9' => digits.push(c),
            ' ' | '-' | '(' | ')' | '.' => {}
            _ => return bad,
        }
    }
    let international = plus || digits.starts_with("00");
    if !plus && digits.starts_with("00") {
        digits.drain(..2);
    }
    if !international {
        // 没有国家码时只认大陆手机号写法；其他国家必须写 + 国家码，避免猜错
        let is_cn = digits.len() == 11
            && digits.starts_with('1')
            && matches!(digits.as_bytes()[1], b'3'..=b'9');
        if !is_cn {
            return bad;
        }
        digits.insert_str(0, "86");
    }
    if !(8..=15).contains(&digits.len()) || digits.starts_with('0') {
        return bad;
    }
    let Some(cc) = allowed_cc.iter().find(|cc| digits.starts_with(cc.as_str())) else {
        return Err(ParseError::CountryNotAllowed);
    };
    let national = &digits[cc.len()..];
    let shape_ok = match cc.as_str() {
        "86" => {
            national.len() == 11
                && national.starts_with('1')
                && matches!(national.as_bytes()[1], b'3'..=b'9')
        }
        // 北美号码计划：区号与交换码首位均为 2-9
        "1" => {
            national.len() == 10
                && matches!(national.as_bytes()[0], b'2'..=b'9')
                && matches!(national.as_bytes()[3], b'2'..=b'9')
        }
        _ => national.len() >= 4,
    };
    if !shape_ok {
        return bad;
    }
    let masked = if national.len() >= 8 {
        format!(
            "+{cc} {}****{}",
            &national[..3],
            &national[national.len() - 4..]
        )
    } else {
        format!("+{cc} ****{}", &national[national.len() - 2..])
    };
    Ok(Contact {
        kind: Kind::Phone,
        canonical: format!("+{digits}"),
        masked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cc() -> Vec<String> {
        vec!["86".into(), "1".into()]
    }

    fn phone(s: &str) -> Result<String, ParseError> {
        parse(s, &cc()).map(|c| c.canonical)
    }

    #[test]
    fn mainland_numbers_normalize_to_one_form() {
        for s in [
            "13800138000",
            "+8613800138000",
            "+86 138 0013 8000",
            " +86-138-0013-8000 ",
            "008613800138000",
        ] {
            assert_eq!(phone(s).as_deref(), Ok("+8613800138000"), "{s:?}");
        }
        assert_eq!(
            parse("13800138000", &cc()).unwrap().masked,
            "+86 138****8000"
        );
    }

    #[test]
    fn north_american_numbers() {
        for s in ["+1 (503) 555-0142", "+15035550142", "+1.503.555.0142"] {
            assert_eq!(phone(s).as_deref(), Ok("+15035550142"), "{s:?}");
        }
        assert_eq!(
            parse("+15035550142", &cc()).unwrap().masked,
            "+1 503****0142"
        );
        // 区号首位不能是 0/1；缺少国家码不猜
        assert_eq!(phone("+1 (103) 555-0142"), Err(ParseError::InvalidPhone));
        assert_eq!(phone("5035550142"), Err(ParseError::InvalidPhone));
        assert_eq!(phone("+1 503 555 014"), Err(ParseError::InvalidPhone));
    }

    #[test]
    fn rejects_malformed_and_disallowed_countries() {
        for s in [
            "",
            "abc",
            "+86 12345",
            "12800138000",
            "+86 1380013800x",
            "+",
            "+0123456789",
            "138-0013-80000",
            "+8613800138000000",
        ] {
            assert_eq!(phone(s), Err(ParseError::InvalidPhone), "{s:?}");
        }
        // 不在允许列表内的国家
        assert_eq!(phone("+44 7911 123456"), Err(ParseError::CountryNotAllowed));
        assert_eq!(
            parse("+447911123456", &["44".into()]).unwrap().canonical,
            "+447911123456"
        );
    }

    #[test]
    fn emails_are_lowercased_and_validated() {
        let c = parse("  Foo.Bar+x@Example.COM ", &cc()).unwrap();
        assert_eq!(
            (c.kind, c.canonical.as_str(), c.masked.as_str()),
            (Kind::Email, "foo.bar+x@example.com", "f***@example.com")
        );
        for bad in [
            "a@b",
            "@example.com",
            "a@@example.com",
            "a b@example.com",
            ".a@example.com",
            "a..b@example.com",
            "a@-x.com",
            "a@x.c",
            "a@exam_ple.com",
            "名字@example.com",
            "a@x.1com",
        ] {
            assert_eq!(parse(bad, &cc()), Err(ParseError::InvalidEmail), "{bad:?}");
        }
        assert!(parse(&format!("{}@example.com", "a".repeat(65)), &cc()).is_err());
    }
}
