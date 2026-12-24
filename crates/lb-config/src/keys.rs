//! Key-chord grammar shared by bindings: `cmd+shift+d`, sequences `ctrl+a d`.
//!
//! Modifiers (canonical order): `cmd ctrl alt shift`. Aliases: `super command ⌘ win` → cmd,
//! `control ⌃` → ctrl, `option opt meta ⌥` → alt, `⇧` → shift.
//! Keys: `a`-`z`, `0`-`9`, punctuation (`[ ] ; ' , . / \ - = \``), `enter tab space backspace
//! escape delete insert home end pageup pagedown up down left right f1`-`f24`, `plus`.
//! A symbol can also be written as it is typed (`ctrl+b %`), whatever keys that takes.
//! Aliases: `return`→enter, `esc`→escape, `del`→delete, `pgup`/`pgdn`, `arrowup`… .

/// Normalise one chord or a space-separated sequence. Errors name the bad part.
pub fn normalize(keys: &str) -> Result<String, String> {
    let mut out = Vec::new();
    for chord in keys.split_whitespace() {
        out.push(normalize_chord(chord)?);
    }
    if out.is_empty() {
        return Err("empty key binding".into());
    }
    Ok(out.join(" "))
}

fn normalize_chord(chord: &str) -> Result<String, String> {
    let lower = chord.to_lowercase();
    // `cmd++` / `cmd+plus`: a trailing '+' is the key itself.
    let (mods_part, key) = if let Some(stripped) = lower.strip_suffix("++") {
        (stripped, "+".to_owned())
    } else if lower == "+" {
        ("", "+".to_owned())
    } else {
        match lower.rsplit_once('+') {
            Some((m, k)) => (m, k.to_owned()),
            None => ("", lower.clone()),
        }
    };
    let (mut cmd, mut ctrl, mut alt, mut shift) = (false, false, false, false);
    if !mods_part.is_empty() {
        for m in mods_part.split('+') {
            match m {
                "cmd" | "super" | "command" | "⌘" | "win" | "meta_l" => cmd = true,
                "ctrl" | "control" | "⌃" => ctrl = true,
                "alt" | "option" | "opt" | "meta" | "⌥" => alt = true,
                "shift" | "⇧" => shift = true,
                "" => return Err(format!("bad key binding \"{chord}\": empty modifier")),
                other => {
                    return Err(format!(
                        "bad key binding \"{chord}\": unknown modifier \"{other}\""
                    ));
                }
            }
        }
    }
    let key = normalize_key(&key).ok_or_else(|| {
        let hint = if key.chars().count() == 1 {
            " (chords are written with the Latin letter on the key)"
        } else {
            ""
        };
        format!("bad key binding \"{chord}\": unknown key \"{key}\"{hint}")
    })?;
    let mut s = String::new();
    for (on, name) in [(cmd, "cmd"), (ctrl, "ctrl"), (alt, "alt"), (shift, "shift")] {
        if on {
            s.push_str(name);
            s.push('+');
        }
    }
    s.push_str(&key);
    Ok(s)
}

fn normalize_key(k: &str) -> Option<String> {
    let named = match k {
        "return" | "enter" => "enter",
        "esc" | "escape" => "escape",
        "del" | "delete" => "delete",
        "ins" | "insert" => "insert",
        "bs" | "backspace" => "backspace",
        "tab" => "tab",
        "space" | " " => "space",
        "home" => "home",
        "end" => "end",
        "pgup" | "pageup" => "pageup",
        "pgdn" | "pagedown" => "pagedown",
        "up" | "arrowup" => "up",
        "down" | "arrowdown" => "down",
        "left" | "arrowleft" => "left",
        "right" | "arrowright" => "right",
        "plus" | "+" => "plus",
        "minus" => "-",
        "equal" | "equals" => "=",
        "comma" => ",",
        "period" => ".",
        "slash" => "/",
        "backslash" => "\\",
        "semicolon" => ";",
        "quote" => "'",
        "backquote" | "grave" => "`",
        "bracketleft" => "[",
        "bracketright" => "]",
        _ => "",
    };
    if !named.is_empty() {
        return Some(named.to_owned());
    }
    let mut chars = k.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return writable(c).then(|| c.to_string());
    }
    if let Some(n) = k.strip_prefix('f')
        && let Ok(n) = n.parse::<u8>()
        && (1..=24).contains(&n)
    {
        return Some(k.to_owned());
    }
    None
}

/// The letters, digits and marks of Latin layouts, with and without shift. Those of other scripts are not
/// for chords: whatever is selected, a chord has the Latin letter on the key.
fn writable(c: char) -> bool {
    match u32::from(c) {
        0x21..0x7f | 0xa1..0x250 | 0x1e00..0x1f00 => true,
        0x2010..0x2c00 => c != '₩',
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbols_and_letters_of_other_layouts() {
        for (keys, want) in [
            ("ctrl+b %", "ctrl+b %"),
            ("ctrl+b \"", "ctrl+b \""),
            ("Ctrl+B ?", "ctrl+b ?"),
            ("ctrl+Ö", "ctrl+ö"),
            ("cmd+é", "cmd+é"),
            ("ctrl+b +", "ctrl+b plus"),
        ] {
            assert_eq!(normalize(keys).as_deref(), Ok(want));
        }
        for keys in ["cmd+ㅊ", "ctrl+с", "₩", "cmd+한"] {
            let e = normalize(keys).unwrap_err();
            assert!(e.contains("Latin letter"), "{e}");
        }
    }

    #[test]
    fn normalizes() {
        assert_eq!(normalize("Shift+Cmd+D").as_deref(), Ok("cmd+shift+d"));
        assert_eq!(normalize("ctrl+a   r").as_deref(), Ok("ctrl+a r"));
        assert_eq!(normalize("option+return").as_deref(), Ok("alt+enter"));
        assert_eq!(normalize("cmd++").as_deref(), Ok("cmd+plus"));
        assert_eq!(normalize("cmd+=").as_deref(), Ok("cmd+="));
        assert_eq!(normalize("F12").as_deref(), Ok("f12"));
        assert_eq!(normalize("cmd+shift+]").as_deref(), Ok("cmd+shift+]"));
        assert!(normalize("hyper+x").is_err());
        assert!(normalize("cmd+banana").is_err());
        assert!(normalize("").is_err());
        assert!(normalize("f25").is_err());
    }
}
