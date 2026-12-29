//! Import-only validation: defer recognized remote env references, never widen F6.
use crate::{parse_dynamic_template, TemplateScope};
use quickthorn_api::FavoritesImportUnsupportedReason as Reason;

pub(super) fn remote_validation_template(text: &str) -> Result<String, Reason> {
    if text.len() > crate::dynamic_targets::MAX_TEMPLATE_BYTES {
        return Err(Reason::InvalidTarget);
    }
    let mut checked = String::new();
    let mut cursor = 0;
    let mut tokens = 0;
    while cursor < text.len() {
        let tail = &text[cursor..];
        if tail.starts_with("{{") || tail.starts_with("}}") {
            checked.push_str(&tail[..2]);
            cursor += 2;
            continue;
        }
        if tail.starts_with('{') {
            let end = tail.find('}').ok_or(Reason::InvalidTarget)?;
            tokens += 1;
            if tokens > crate::dynamic_targets::MAX_TEMPLATE_TOKENS {
                return Err(Reason::InvalidTarget);
            }
            let token = &tail[..=end];
            if token.starts_with("{env:") {
                if super::sensitive_environment_name(&token[5..token.len() - 1]) {
                    return Err(Reason::Credentials);
                }
                parse_dynamic_template(token, TemplateScope::Local)
                    .map_err(|_| Reason::InvalidTarget)?;
                checked.push_str("import-variable");
            } else {
                checked.push_str(token);
            }
            cursor += end + 1;
            continue;
        }
        let Some(character) = tail.chars().next() else {
            break;
        };
        checked.push(character);
        cursor += character.len_utf8();
    }
    parse_dynamic_template(&checked, TemplateScope::Remote).map_err(|_| Reason::InvalidTarget)?;
    Ok(checked)
}
