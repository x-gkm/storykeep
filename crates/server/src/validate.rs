//! Input validation helpers. Limits come from `storykeep_shared::limits` and are
//! counted in characters (not bytes).

use chrono::{DateTime, Days, Utc};
use storykeep_shared::{Appearance, BoxPlacement, ItemTransform, limits};

use crate::error::{AppError, AppResult};

fn char_len(s: &str) -> usize {
    s.chars().count()
}

fn no_control_chars(field: &str, s: &str) -> AppResult<()> {
    if s.chars().any(char::is_control) {
        return Err(AppError::bad_request(format!(
            "{field} must not contain control characters"
        )));
    }
    Ok(())
}

/// Trims and checks `min..=max` characters, no control characters.
fn single_line(field: &str, s: &str, min: usize, max: usize) -> AppResult<String> {
    let s = s.trim();
    let n = char_len(s);
    if !(min..=max).contains(&n) {
        return Err(AppError::bad_request(if min <= 1 {
            format!("{field} must be 1 to {max} characters")
        } else {
            format!("{field} must be {min} to {max} characters")
        }));
    }
    no_control_chars(field, s)?;
    Ok(s.to_owned())
}

/// Letters, digits, `_`, `.`, `-`.
pub fn username(s: &str) -> AppResult<String> {
    let s = single_line("username", s, limits::USERNAME_MIN, limits::USERNAME_MAX)?;
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return Err(AppError::bad_request(
            "username may only contain letters, digits, '_', '.' and '-'",
        ));
    }
    Ok(s)
}

/// Not trimmed.
pub fn password(s: &str) -> AppResult<()> {
    let n = char_len(s);
    if !(limits::PASSWORD_MIN..=limits::PASSWORD_MAX).contains(&n) {
        return Err(AppError::bad_request(format!(
            "password must be {} to {} characters",
            limits::PASSWORD_MIN,
            limits::PASSWORD_MAX
        )));
    }
    Ok(())
}

pub fn display_name(s: &str) -> AppResult<String> {
    single_line("display_name", s, 1, limits::DISPLAY_NAME_MAX)
}

pub fn find_name(s: &str) -> AppResult<String> {
    single_line("find_name", s, limits::FIND_NAME_MIN, limits::FIND_NAME_MAX)
}

pub fn box_name(s: &str) -> AppResult<String> {
    single_line("name", s, 1, limits::BOX_NAME_MAX)
}

pub fn appearance(a: &Appearance) -> AppResult<()> {
    a.validate().map_err(AppError::bad_request)
}

pub fn transform(t: &ItemTransform) -> AppResult<()> {
    t.validate().map_err(AppError::bad_request)
}

pub fn placement(p: &BoxPlacement) -> AppResult<()> {
    p.validate().map_err(AppError::bad_request)
}

/// Trimmed, may be empty.
pub fn note_title(s: &str) -> AppResult<String> {
    let s = s.trim();
    if char_len(s) > limits::NOTE_TITLE_MAX {
        return Err(AppError::bad_request(format!(
            "title must be at most {} characters",
            limits::NOTE_TITLE_MAX
        )));
    }
    no_control_chars("title", s)?;
    Ok(s.to_owned())
}

/// Not trimmed (whitespace may be meaningful), may be empty.
pub fn note_body(s: &str) -> AppResult<String> {
    if char_len(s) > limits::NOTE_BODY_MAX {
        return Err(AppError::bad_request(format!(
            "body must be at most {} characters",
            limits::NOTE_BODY_MAX
        )));
    }
    Ok(s.to_owned())
}

/// Trimmed, may be empty.
pub fn caption(s: &str) -> AppResult<String> {
    let s = s.trim();
    if char_len(s) > limits::CAPTION_MAX {
        return Err(AppError::bad_request(format!(
            "caption must be at most {} characters",
            limits::CAPTION_MAX
        )));
    }
    Ok(s.to_owned())
}

pub fn place_name(s: &str) -> AppResult<String> {
    single_line("name", s, 1, limits::NOTE_TITLE_MAX)
}

pub fn position(lat: f64, lon: f64) -> AppResult<()> {
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err(AppError::bad_request("there is no such place on the map"));
    }
    Ok(())
}

/// When something sealed now may be opened.
pub fn opens_at(at: DateTime<Utc>) -> AppResult<()> {
    let now = Utc::now();
    if at <= now {
        return Err(AppError::bad_request(
            "the opening time must be in the future",
        ));
    }
    if at > now + Days::new(366 * u64::from(limits::SEAL_MAX_YEARS)) {
        return Err(AppError::bad_request("the opening time is too far away"));
    }
    Ok(())
}

/// Trimmed, not empty.
pub fn comment(s: &str) -> AppResult<String> {
    let s = s.trim();
    if !(1..=limits::COMMENT_MAX).contains(&char_len(s)) {
        return Err(AppError::bad_request(format!(
            "comment must be 1 to {} characters",
            limits::COMMENT_MAX
        )));
    }
    Ok(s.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn username_rules() {
        assert_eq!(username("  alice ").unwrap(), "alice");
        assert!(username("al").is_err());
        assert!(username("al ice").is_err());
        assert!(username(&"a".repeat(33)).is_err());
    }

    #[test]
    fn find_name_trims_and_limits() {
        assert_eq!(find_name("  Blue Fox ").unwrap(), "Blue Fox");
        assert!(find_name("ab").is_err());
        assert!(find_name("a\nb c").is_err());
    }

    #[test]
    fn transform_rejects_out_of_range() {
        assert!(transform(&ItemTransform::default()).is_ok());
        assert!(
            transform(&ItemTransform {
                x: 0.9,
                ..ItemTransform::default()
            })
            .is_err()
        );
        assert!(
            transform(&ItemTransform {
                scale: f32::NAN,
                ..ItemTransform::default()
            })
            .is_err()
        );
    }
}
