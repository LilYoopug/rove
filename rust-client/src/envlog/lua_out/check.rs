//! The self-check: compile the output with the engine's Luau compiler.

/// Ok, or the 1-based line of the first error and its message.
#[cfg(feature = "rust-host")]
pub fn compile(text: &str) -> Result<(), (Option<usize>, String)> {
    match mlua::chunk::Compiler::new().compile(text.as_bytes()) {
        Ok(_) => Ok(()),
        Err(e) => {
            let msg = e.to_string();
            Err((error_line(&msg), msg))
        }
    }
}

/// Without the engine there is nothing to check against.
#[cfg(not(feature = "rust-host"))]
pub fn compile(_text: &str) -> Result<(), (Option<usize>, String)> {
    Ok(())
}

/// Luau errors read `[string "..."]:LINE: message` or `:LINE: message`.
fn error_line(msg: &str) -> Option<usize> {
    let mut rest = msg;
    while let Some(p) = rest.find(':') {
        let after = rest[p + 1..].trim_start();
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() && after[digits.len()..].starts_with(':') {
            return digits.parse().ok();
        }
        rest = after;
    }
    None
}

#[cfg(all(test, feature = "rust-host"))]
mod tests {
    #[test]
    fn reports_the_line() {
        let e = super::compile("local a = 1\nlocal = 2\n").unwrap_err();
        assert_eq!(e.0, Some(2), "{}", e.1);
        assert!(super::compile("local a = 1").is_ok());
    }
}
