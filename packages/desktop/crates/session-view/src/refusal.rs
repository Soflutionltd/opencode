//! What a provider's refusal means for the user. The service only names its kind, since a provider's
//! own words can quote the prompt or the key.

const SAID: &str = "Provider request failed: ";

/// A sentence for what the service told, when it is one of the kinds it names.
pub fn plain(message: &str) -> Option<&'static str> {
    Some(match message.trim().strip_prefix(SAID)? {
        "quota_exceeded" => opencode_i18n::t!("rune.arc.refused.quota"),
        "rate_limit" => opencode_i18n::t!("rune.arc.refused.rate"),
        "authentication" => opencode_i18n::t!("rune.arc.refused.account"),
        "context_overflow" => opencode_i18n::t!("rune.arc.refused.long"),
        "content_filter" => opencode_i18n::t!("rune.arc.refused.filter"),
        "invalid_request" => opencode_i18n::t!("rune.arc.refused.invalid"),
        "timeout" => opencode_i18n::t!("rune.arc.refused.timeout"),
        "network" => opencode_i18n::t!("rune.arc.refused.network"),
        "incomplete" => opencode_i18n::t!("rune.arc.refused.incomplete"),
        "provider" => opencode_i18n::t!("rune.arc.refused.provider"),
        _ => return None,
    })
}
