//! The same byte inputs run under libFuzzer and in workspace tests.

pub mod backends;
pub mod contract;

/// One stream per input, so later lines see earlier session state.
pub fn claude_lines(data: &[u8]) {
    let mut parser = h7_backend_claude::Parser::new();
    for line in data.split(|&byte| byte == b'\n') {
        parser.line(&String::from_utf8_lossy(line));
    }
}

pub fn lenient_json(data: &[u8]) {
    let _ = h7_backend_contract::lenient::lenient(&String::from_utf8_lossy(data));
}
