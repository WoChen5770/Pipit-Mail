use regex::Regex;
use std::sync::LazyLock;

pub(super) fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("built-in privacy rule")
}

// Prefix patterns adapted from the MIT-licensed gitleaks rule set:
// https://github.com/gitleaks/gitleaks/blob/master/config/gitleaks.toml
// Attribution and license are in gitleaks-LICENSE.txt. These rules do not use look-around.
pub(super) static API_KEYS: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?:sk-(?:proj-|svcacct-)?[A-Za-z0-9_-]{20,}|(?:AKIA|ASIA)[A-Z0-9]{16}|gh[pousr]_[A-Za-z0-9]{30,255}|github_pat_[A-Za-z0-9_]{40,255}|xox[baprs]-[A-Za-z0-9-]{10,255}|AIza[0-9A-Za-z_-]{35})",
    )
});
