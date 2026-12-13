//! Bounded, single-pass display templates; substituted player text is never reparsed.

/// A template is malformed, loses a required value or exceeds its output budget.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("Некорректный шаблон строки: {0}")]
pub struct TemplateError(String);

/// Validate required named fields and the largest possible Unicode output.
/// Six-digit RGB markers remain literal display metadata and require no value.
pub fn validate_template(
    text: &str,
    fields: &[(&str, usize)],
    maximum_output: usize,
) -> Result<(), TemplateError> {
    if text.trim().is_empty() || text.chars().count() > 1024 || text.chars().any(char::is_control) {
        return Err(TemplateError("длина или управляющие символы".into()));
    }
    let mut seen = vec![false; fields.len()];
    let mut tail = text;
    let mut length = 0usize;
    while let Some(start) = tail.find('{') {
        if tail[..start].contains('}') {
            return Err(TemplateError("лишняя скобка".into()));
        }
        length = length.saturating_add(tail[..start].chars().count());
        let after = &tail[start + 1..];
        let end = after
            .find('}')
            .ok_or_else(|| TemplateError("незакрытое поле".into()))?;
        let field = &after[..end];
        if let Some((index, (_, bound))) = fields
            .iter()
            .enumerate()
            .find(|(_, (name, _))| *name == field)
        {
            seen[index] = true;
            length = length.saturating_add(*bound);
        } else if field.len() == 6 && field.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            length = length.saturating_add(8);
        } else {
            return Err(TemplateError(format!("неизвестное поле {{{field}}}")));
        }
        tail = &after[end + 1..];
    }
    if tail.contains('}') || seen.contains(&false) {
        return Err(TemplateError(
            "лишняя скобка или отсутствует обязательное поле".into(),
        ));
    }
    length = length.saturating_add(tail.chars().count());
    if length > maximum_output {
        return Err(TemplateError("превышен предел результата".into()));
    }
    Ok(())
}

/// Substitute only fields present in the original template, preserving unknown/RGB markers.
/// Callers validate templates and value bounds before accepting a data definition.
pub fn render(template: &str, values: &[(&str, &str)]) -> String {
    let mut result = String::new();
    let mut tail = template;
    while let Some(start) = tail.find('{') {
        result.push_str(&tail[..start]);
        let after = &tail[start + 1..];
        let Some(end) = after.find('}') else {
            result.push_str(&tail[start..]);
            return result;
        };
        let field = &after[..end];
        if let Some((_, value)) = values.iter().find(|(name, _)| *name == field) {
            result.push_str(value);
        } else {
            result.push_str(&tail[start..start + end + 2]);
        }
        tail = &after[end + 1..];
    }
    result.push_str(tail);
    result
}
