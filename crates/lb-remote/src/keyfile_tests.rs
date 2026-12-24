//! Files written by macOS's `ssh-keygen` (LibreSSL) for keys made for this test and used nowhere,
//! and files that the machine's own `openssl` writes in the other ciphers.

use super::*;

/// Label, `DEK-Info` value, body, and the public key ssh-keygen wrote next to it. All encrypted
/// with "secret".
const FILES: &[(&str, &str, &str, &str)] = &[
    (
        "EC PRIVATE KEY",
        "AES-128-CBC,DA272DC4E0CCE8F53F5B9E16A9D11DC5",
        "91bfkfIoQ7ruph0w+plDIoBeD19FueOEbCon9I9Gl8dStcFdVSIX0lUGUbKD6XNl87gx9nl9hON52Mec\
         5mb5u5XCGr+K7YrnJdVj7+krX5XGIoraalxglbY4Al4UxYYCm1hokDGAkYTtQIrYq0u4i9QMattg99Rp\
         htwxegFkdFoiBAxMkbot+aqZxWz3ny5SKaqx0ljvMpak4Ktbs0JkhSJa+LajYb4eLBsHNKAMNwEJDUQW\
         gVwzzIBCzvdc+AVMkwioWnjpgVT96dOIxTnIPHieLDiOKuNHigmigE4LzfAHgkN+7T04WO3IA0FP+Kg/\
         YmNPAHH2fP8GASxlYpoko0ydTbGcVq1aqX59JYWZifU/cbsoAW7IFP/f3UVwVAwZgfUY3aHigf4bbORS\
         1aU8w9rBhGY3gJaDP+HXjZaXtQL/tI2xk+ZdTo8o8O+DM4XAM4IbjDOArWfvtDUOmw/lNZ+/zW/aiLjp\
         W2bZCaZx5Q0=",
        "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBCh15Y0l\
         2PrtIzbcfs5w5zImKCXvCUuboiGG+xszMHNlHurRhHfRT96GNVzfUge0khnfSZgSY265PItaSWabZ5w=",
    ),
    (
        "EC PRIVATE KEY",
        "AES-128-CBC,D414B49E4863A22396E73C2733A98B7D",
        "GXWmDZZhVf/OG7cDeqdK4N/hUJtEIahNKunHaXfO5SvjiQsjvrveW+qaBk7UA59W62CRt9oxC7Rran3F\
         qkKVa5t0IJaP3yaxNT1a2w/O3XMVXcffuoVuiLV1QMh3L6mc4v6+NzGo3t4nGVIGXGV2JHOHCV27Rwuu\
         uepzu5YmJ171u6GpWobsRTqd9tH3J1ZkbgLNQgGh615vY+erel6KREB6n01MsjsH6CYeAxZhr5X+m0ja\
         9sQ4VcqKdwOWfkx+VYkNgqNhVOH76MzRsxpPy/14MovlY9LFJEs9WQBUWd8CiBnbK55sBawMRTp3wtuq\
         ll6zvQ6uaIBR7CIX8zbgMvXkOFl6h37J+n04ULEDobvDCMC+f6qh60wZsqbE91WcLlM2jShLdI1PvvQ2\
         GdUwpPVX78CnFahOAWwww1Ve5ccu9Uq9iWKm4PCqttHXVXrtDkzIm+g3w96d9E79BzDvE1KFSpOnU47+\
         97TPT8JWPgk8n99ItWVuMtbNFv2oX/mu3/khZp5/gnqHAYrJjmz/QmW/R1EFiOZbJPQJgew2TUAcbMfe\
         cRnH0NFm4JwG+pSCP8xq45EKLMGqAz4iqFpq7+cVQL0EWzGwZcuXx4eT5oaJjqe2Mn23y9hJswP202YK\
         XawVctvvgGTmDp+1eB4iWB3ef7PLfabLNiyzsD+rOu6cGL9DQxggbM3pYcR6iq5NaevSLb8psgoo+0Em\
         /a3Q9mELXVBavZ4+rX3pMcL4GhB2yeWKfGT6PioteXWHB02Rii3iOduDCp5KEq2W5YKgUDFgo6oqfcMe\
         RNS26V7tDNudggeVXAqPpvijMUu7GFQxbdVrI8LDFqilaQUQ6vFSIPsxeMkDGFKQQIPrd56ESqZ7jQal\
         ndKDFS4CIJ9D0GLF2vw8MUQaswOlYs4JXJMeoA==",
        "ecdsa-sha2-nistp521 AAAAE2VjZHNhLXNoYTItbmlzdHA1MjEAAAAIbmlzdHA1MjEAAACFBABdyukK\
         emZdFb8vFuiBiFKmN+7AYWnZuRvJDpFBE5QI0JS2X8gimrtGLQQSsQLY2R+bOk/RsfIpXXw9riEvaJXH\
         MADNkEE/2qC56t9w8B8KWQGpBFAh0PD3C0VXiBacem8jelJCHVcQkLRMdOmxz+qvYQMtfWrz2cSfcfLk\
         Uf+0mqcMyg==",
    ),
    (
        "ENCRYPTED PRIVATE KEY",
        "",
        "MIIBzzBJBgkqhkiG9w0BBQ0wPDAbBgkqhkiG9w0BBQwwDgQI1+Cdget/cJICAggAMB0GCWCGSAFlAwQB\
         AgQQc7qvSv/94a8hYfssyOChtQSCAYDs+CLnFy5h0ZFhqNR8lK79+xl6pZ7FKoUFk1GT5Z9p60yq/i9R\
         Y25/WowoAzRvIHyinKbuCyUUzSrmOPzrkmuFcjmc6UdlKgyIPwsMVQ3yXTZUGNrWHRaDoZmM89FG+kVh\
         UfIcTGUhquMj6Z72gR/Qo6QbDkHnZMUzdsuboa3r0aQSYw8xEx4EyGd/iwG8IcZd/9gmvv84XHuqbR5x\
         MTB81fCM41GaXzMHGvUqloisfJFaEGg2RltHkQ+UcFKNPk7SVdUH+odtsBQRm21ABrGW5Dx20K5VNO21\
         AA0ViWF+bEKzaANCZangAVvKetSgxt43U/QTYOmWLoswWhT0QhMXESvJkyR2LcULXdJOL9+fv7r7zq0s\
         puYT6cU5PAwWt6pJS3F9fnbJJHzzTXTzPdxF+6a6YU7QHuvb5hSUSZnboD0LXZFpQd22G3gGAgSHV8eJ\
         guu7GbNis//NYS1TOmsPyW19z6LKEOu6WSC3FbgDs52EI6Fbfl9EV4+EVTf3kto=",
        "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBGV/3qrn\
         Uo6FJT5zaS/uVsmYhooniyksJeuNSk5TAdwrc1BikaN25xuW1F017aHTjYul40xdGy+lqPgyCdOMMLI=",
    ),
    (
        "ENCRYPTED PRIVATE KEY",
        "",
        "MIICbzBJBgkqhkiG9w0BBQ0wPDAbBgkqhkiG9w0BBQwwDgQIySKfaq9kJ4wCAggAMB0GCWCGSAFlAwQB\
         AgQQBnyFRcAo+hrLCrR9+X/NfgSCAiDw/XWgX6q1ITJsPaBSZSrqfhH8KtoTt9bFYg1sTX+THsJUHvhF\
         SmretmoxzvZlbfRnWhOYg8ePEo3/USrXRUGW/hcQYRFDNiAXzmg3xZViazQdEdvufs2hCIYwjQvaZAB7\
         FP1TyqPLOCLKQLlS1aK8tgVRhvRVA5zmG4VohIOBMhgJhUnOY89N9vIr4IjcpLDdnumoxE2LlasdGySZ\
         frV9DiFGrttglb3MhYCr5UlgjlvJbVuYx4asA7co3RgnIwxt87C374Ks0QedUfvxG/eS6nQ2Q7Lp1D/l\
         MlfK42fD48vQmA6abQ2baaevkV2pNnlMAnZtd/OVKa2CH83E9z2mWGx5IJUROkVVty4UgEA0waAIuZlg\
         8emTLEYtiuxGE9y6uXdUtJyh1Br75D/y5AnjhKTpA5/3hPKpMkt/vJ+b0HjW1tPWEfsHInaU+qjVjiMk\
         wfOzdZzvLJyPw7vSqD1Bfg+Of1fV2CpRHbwALXXrm48SdlMrOOuD+d7MBqHyD1e3Hf/Y1wTBPk5hvp/n\
         a5O9YZXllg+0gOieWarfmPMS3lnb5JWWZ+KejwpSYBFisQPWaA/gfFjFHc/49UEYJM97tlEHdtOEd+XU\
         vfEbSC+w59f5DNw0HK7KfDPxZHPbkKSyn+Hdk9WHxPlel0cg5n2PJoFTGdSrM6Tnc2o4kXtC1oZcViF6\
         UI2BlGyWZDZGtTOCPMRmoTUpar7zKEFZsw34",
        "ecdsa-sha2-nistp384 AAAAE2VjZHNhLXNoYTItbmlzdHAzODQAAAAIbmlzdHAzODQAAABhBPik8jSy\
         8F4YFjclRyHOZBbNhBRZ7ctQpgUdWNk3bTP2BL0yKjn8nTV3bURsaSS8A5purD1UjOtLNq7ALGAsZgcN\
         +bXdXI632LbdeufV27NOqe8FU/kTLXNT56cEdK3dmQ==",
    ),
    (
        "ENCRYPTED PRIVATE KEY",
        "",
        "MIIDDzBJBgkqhkiG9w0BBQ0wPDAbBgkqhkiG9w0BBQwwDgQI6uH1drVTOfoCAggAMB0GCWCGSAFlAwQB\
         AgQQN7nvwU4rs89AGpVqWzBRZASCAsD69WH+JKJ4Un7JvisLsKnwnSL5GXT++zsU4mNWEHNDfIWOYxz4\
         rgSC2JSi2w7qfQK76V1etKR+81/aDyMhVDPvumbrUlpLtG3mG4l5clmfgDTrI0GpwwmIjxP9TUjX695M\
         C4GRFle3t3LBWeAEUScLFM9cPHSbJPXgZpCTvF+C50i5+NKKG3ejeDwfSuqIw24+jyVvuiLIUZZQyZMm\
         Qy+w4zoyJ9NSmCkA+aDNqhFSjsbYgy58YKPkihYhwwdRryGlEOY+fI5tGVTHfHDAm28G50qpbJZIycCw\
         s1wb5ZbDj6lqVJowus2+js1PN835OHRzuTh/PiRy03L58WbWHP7LHCrZ3NXrp+QH2Ip2RdcpQffWHZsV\
         CjRE9bUt9SHW3ue1fDucPW2g7IBE7AaDyN7Hw8DOzSJgeidBjEKYqhTiuzJnvIDjlatM7DkwlkqqzFAu\
         XTkj9whFWvmk/dKHsrc6ZffIFbkOOtXpEo9Q4ITbGDsuG6qZ5WJaSDphD/uEI0W7bI1wjX9Ggn74RycD\
         LtDE4/fHD+BR9iS1HyQo7Lpmi6rSE3bbRnjMbc7hrP7FYz95EBbjm3xcTo90cxRy5GJfqMJ9Caw3wcMz\
         J0F+9oChdWHRxrzNA4mzaegAJ9wRtiJ+wHp0vp5X1Euw3UTdqYOUmvuqOyE90KMdO3St09x3enDdey/9\
         1q2GQ315T3dfe/ynCyAltned26bOjWUJTI0VrdJkkoLbh7hnYZHbEyXmYXlScd/8FVfwjVjSHMIL4cwH\
         gbYXNf1sxKq52oosp3FAz0f7kJbq5gIcQbGHcPtKcaMyHaWD+7xSn1DwYmYeTrodMHZSk7YwskOKGo3N\
         FGKjAOnkIHY8xiKsgQpX2wAXfFViFDKdoPW4X+KnPGOa403hj0flUFnDoBgCdjz96BmwrmlN5YGNJOwy\
         acpqET14jA==",
        "ecdsa-sha2-nistp521 AAAAE2VjZHNhLXNoYTItbmlzdHA1MjEAAAAIbmlzdHA1MjEAAACFBADZEgtc\
         iLJhz1uUbTY66sRZlnChzexDEzcpjBBZvW6/IPWxbeTlEvpss70+igJn4Yxq2Su/nTh6DK/4AO5YfmnL\
         9QDniZA2pEo4kngWieVH/jlOC0q7zj2cpcFMHtBb/rwhPV6SPMYt0NLNkbipP0J1tNkkzeqbFlTU145o\
         RM/t4Vfunw==",
    ),
    (
        "PRIVATE KEY",
        "",
        "MIICrgIBADCCAc8GByqGSM49AgEwggHCAgEBME0GByqGSM49AQECQgH/////////////////////////\
         /////////////////////////////////////////////////////////////zCBngRCAf//////////\
         ///////////////////////////////////////////////////////////////////////////8BEFR\
         lT65YY4cmh+SmiGgtoVA7qLacluZsxXzuLSJkY7xCeFWGTlR7H6TexZSwL07sb8HNXPfiD0sNPHvRR/U\
         a1A/AAMVANCeiAApHLhTlsxnFzkyhKqg2mS6BIGFBADGhY4GtwQE6c2ePstmI5W0QpxkgTkFP7Uh+Civ\
         YGtNPbqhS1537+dZKP4dwSei/6jeM0izwYVqQpv5fn4xwuW9ZgEYOSlqeJo7wARcil+0LH0b2Zj1RElX\
         m0RoF6+9Fyc+ZiyX7nKZXvQmQMVQuQE/rQdhNTxwhqJywkCIvpR2n9FmUAJCAf//////////////////\
         ////////////////////////+lGGh4O/L5Zrf8wBSPcJpdA7tcm4iZxHrrtvtx6ROGQJAgEBBIHVMIHS\
         AgEBBEF3IlHVqrMBoadHzkSWBAeR9ktWy3EbYldv2ug+SZvhKCSqTms4Gxr07OSqXL1CYsd6u97C0ELc\
         pzVg+fTpMIWcJKGBiQOBhgAEAfhGKY5o2hU2V4uNC0PcdrhR9WpkgnjOQYDC7gfUp36oDI/3pC+yvBnw\
         02sPAKRM03FmtspZ/q4dvEbmDuvGpFvWAa+/skl1SD2iCDwXJ8Nd47Ji3Rv7zhx7Sdwv6AkB5Krant5P\
         0bj/2pMevO88CjzI6WGsnYXA6qGaVDqANa4cQIGd",
        "ecdsa-sha2-nistp521 AAAAE2VjZHNhLXNoYTItbmlzdHA1MjEAAAAIbmlzdHA1MjEAAACFBAH4RimO\
         aNoVNleLjQtD3Ha4UfVqZIJ4zkGAwu4H1Kd+qAyP96QvsrwZ8NNrDwCkTNNxZrbKWf6uHbxG5g7rxqRb\
         1gGvv7JJdUg9ogg8FyfDXeOyYt0b+84ce0ncL+gJAeSq2p7eT9G4/9qTHrzvPAo8yOlhrJ2FwOqhmlQ6\
         gDWuHECBnQ==",
    ),
];

fn file(label: &str, dek: &str, body: &str) -> String {
    let head = if dek.is_empty() {
        String::new()
    } else {
        format!("Proc-Type: 4,ENCRYPTED\nDEK-Info: {dek}\n\n")
    };
    let lines: Vec<&str> = body
        .as_bytes()
        .chunks(64)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect();
    format!(
        "-----BEGIN {label}-----\n{head}{}\n-----END {label}-----\n",
        lines.join("\n")
    )
}

fn public(k: &PrivateKey) -> String {
    let line = k.public_key().to_openssh().unwrap();
    line.split(' ').take(2).collect::<Vec<_>>().join(" ")
}

#[test]
fn files_of_macos_are_read() {
    for (label, dek, body, want) in FILES {
        let text = file(label, dek, body);
        let encrypted = *label != "PRIVATE KEY";
        if encrypted {
            assert_eq!(read(&text, None).unwrap_err(), KeyFileError::Encrypted);
            for wrong in ["", "Secret", "secret "] {
                let e = read(&text, Some(wrong)).unwrap_err();
                assert_eq!(e, KeyFileError::WrongPassphrase, "{label} {wrong:?}");
            }
        }
        let key = read(&text, encrypted.then_some("secret")).unwrap();
        assert_eq!(public(&key), *want, "{label}");
        // Windows line ends change nothing.
        let crlf = text.replace('\n', "\r\n");
        let key = read(&crlf, encrypted.then_some("secret")).unwrap();
        assert_eq!(public(&key), *want, "{label}");
    }
}

/// One wrong passphrase in 256 leaves valid padding: that must not be mistaken for a damaged or
/// unsupported file, and never for a key.
#[test]
fn a_wrong_passphrase_is_always_called_that() {
    for (label, dek, body, _) in FILES.iter().filter(|f| !f.1.is_empty()) {
        let text = file(label, dek, body);
        for i in 0..3000 {
            let e = read(&text, Some(&format!("guess {i}"))).unwrap_err();
            assert_eq!(e, KeyFileError::WrongPassphrase, "{label} {i}");
        }
    }
}

#[test]
fn every_cipher_of_openssl() {
    let dir = tempfile::tempdir().unwrap();
    let path = |n: &str| dir.path().join(n).to_str().unwrap().to_string();
    let run = |args: &[&str]| {
        std::process::Command::new("openssl")
            .args(args)
            .output()
            .is_ok_and(|o| o.status.success())
    };
    let ec = path("ec");
    let rsa = path("rsa");
    if !run(&[
        "ecparam",
        "-genkey",
        "-noout",
        "-name",
        "secp384r1",
        "-out",
        &ec,
    ]) || !run(&["genrsa", "-out", &rsa, "2048"])
    {
        println!("SKIP: no openssl");
        return;
    }
    let mut done = Vec::new();
    for (plain, kind) in [(&ec, "ec"), (&rsa, "rsa")] {
        let want = public(&read(&std::fs::read_to_string(plain).unwrap(), None).unwrap());
        let out = path("out");
        let mut check = |how: String, made: bool| {
            if !made {
                println!("SKIP: this openssl does not write {kind} {how}");
                return;
            }
            let text = std::fs::read_to_string(&out).unwrap();
            assert_eq!(read(&text, None).unwrap_err(), KeyFileError::Encrypted);
            let e = read(&text, Some("no")).unwrap_err();
            assert_eq!(e, KeyFileError::WrongPassphrase, "{kind} {how}");
            let key = read(&text, Some("pä ss")).unwrap_or_else(|e| panic!("{kind} {how}: {e}"));
            assert_eq!(public(&key), want, "{kind} {how}");
            done.push(format!("{kind} {how}"));
        };
        for cipher in ["-aes128", "-aes192", "-aes256", "-des3"] {
            let mut args = vec![kind, "-in", plain, "-out", &out, cipher];
            args.extend(["-passout", "pass:pä ss"]);
            // OpenSSL 3 and later write PKCS#8 from `rsa` unless told otherwise.
            let mut old = args.clone();
            old.push("-traditional");
            let made = (kind == "rsa" && run(&old)) || run(&args);
            check(format!("PEM {cipher}"), made);
        }
        for cipher in ["aes-128-cbc", "aes-256-cbc", "des3"] {
            for prf in ["hmacWithSHA1", "hmacWithSHA256", "hmacWithSHA512"] {
                let mut args = vec!["pkcs8", "-topk8", "-in", plain, "-out", &out];
                args.extend(["-v2", cipher, "-v2prf", prf, "-passout", "pass:pä ss"]);
                let made = run(&args);
                check(format!("PKCS#8 {cipher} {prf}"), made);
            }
        }
    }
    println!("read: {done:?}");
}

#[test]
fn what_cannot_be_read_says_why() {
    for text in [
        "",
        "hello\n",
        "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
    ] {
        assert_eq!(read(text, None).unwrap_err(), KeyFileError::NotAKey);
    }
    for label in [
        "PRIVATE KEY",
        "ENCRYPTED PRIVATE KEY",
        "EC PRIVATE KEY",
        "RSA PRIVATE KEY",
        "DSA PRIVATE KEY",
        "OPENSSH PRIVATE KEY",
    ] {
        for body in ["", "AAAA", "MAA=", "MIIB", "*"] {
            for pass in [None, Some("x")] {
                let e = read(&file(label, "", body), pass).unwrap_err();
                assert!(
                    matches!(e, KeyFileError::Unsupported(_))
                        || (pass.is_some() && e == KeyFileError::WrongPassphrase),
                    "{label} {body:?} {pass:?}: {e}"
                );
            }
        }
    }
    for dek in ["DES-CBC,0011223344556677", "RC2-CBC,0011223344556677"] {
        let e = read(&file("RSA PRIVATE KEY", dek, "AAAA"), None).unwrap_err();
        assert_eq!(e, CIPHER);
    }
    for dek in [
        "AES-128-CBC",
        "AES-128-CBC,00",
        "AES-128-CBC,é",
        "DES-EDE3-CBC,zz11223344556677",
    ] {
        let e = read(&file("RSA PRIVATE KEY", dek, "AAAA"), None).unwrap_err();
        assert_eq!(e, FORMAT, "{dek}");
    }
}

/// Another curve over the same field, or a public key that is not the private key's.
#[test]
fn a_changed_curve_or_public_key_is_refused() {
    let (_, _, body, want) = FILES.iter().find(|f| f.0 == "PRIVATE KEY").unwrap();
    let der = base64::engine::general_purpose::STANDARD
        .decode(body)
        .unwrap();
    assert_eq!(public(&pkcs8_key(&der).unwrap()), *want);
    let hex = |s: &str| -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    };
    let order = hex(CURVES[2].order);
    let at = der.windows(order.len()).position(|w| w == order).unwrap();
    let mut other = der.clone();
    other[at + 40] ^= 1;
    assert_eq!(pkcs8_key(&other).unwrap_err(), CURVE);
    let mut other = der.clone();
    *other.last_mut().unwrap() ^= 1;
    assert!(pkcs8_key(&other).is_err());
}
