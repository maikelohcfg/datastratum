//! Decode one PostgreSQL identifier as emitted by the native catalog deparser.

pub(crate) fn identifier(input: &mut &str) -> Option<String> {
    if let Some(rest) = input.strip_prefix('"') {
        let mut value = String::new();
        let mut chars = rest.chars();
        loop {
            match chars.next()? {
                '"' if chars.as_str().starts_with('"') => {
                    chars.next();
                    value.push('"');
                }
                '"' => {
                    *input = chars.as_str();
                    break;
                }
                c => value.push(c),
            }
            if value.len() > 63 {
                return None;
            }
        }
        return (!value.is_empty()).then_some(value);
    }
    // PostgreSQL folds ASCII uppercase in unquoted names. Native deparse quotes
    // names that need preservation. Non-ASCII bytes are valid identifier letters.
    let mut end = 0;
    for (i, c) in input.char_indices() {
        if c == '_'
            || c.is_ascii_lowercase()
            || !c.is_ascii()
            || (i != 0 && (c.is_ascii_digit() || c == '$'))
        {
            end = i + c.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 || end > 63 {
        return None;
    }
    let (name, rest) = input.split_at(end);
    *input = rest;
    Some(name.to_owned())
}
