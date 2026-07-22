//! Emoji handling for the optional `/group_pack_add` argument.

/// The emoji a sticker gets when the command carries no usable argument.
pub const DEFAULT_EMOJI: &str = "🤖";

/// Take the first whitespace-separated argument as the sticker's emoji, falling
/// back to [`DEFAULT_EMOJI`] when it is absent or isn't an emoji.
pub fn parse_emoji_arg(args: &str) -> String {
    args.split_whitespace()
        .next()
        .filter(|arg| is_emoji(arg))
        .unwrap_or(DEFAULT_EMOJI)
        .to_owned()
}

/// Is this string a single emoji (possibly a ZWJ sequence, a flag, or one with
/// a skin-tone modifier)?
///
/// This is a range check rather than a full Unicode emoji-property lookup: it
/// only needs to be good enough to tell "user typed an emoji" from "user typed
/// a word", and Telegram rejects anything invalid anyway.
fn is_emoji(s: &str) -> bool {
    if s.is_empty() || s.chars().count() > 8 {
        return false;
    }
    s.chars().all(is_emoji_char) && s.chars().any(is_emoji_base)
}

fn is_emoji_char(c: char) -> bool {
    is_emoji_base(c) || is_emoji_modifier(c)
}

/// Characters that can carry emoji meaning on their own.
fn is_emoji_base(c: char) -> bool {
    matches!(c as u32,
        0x00A9 | 0x00AE                 // © ®
        | 0x203C | 0x2049               // ‼ ⁉
        | 0x2122 | 0x2139               // ™ ℹ
        | 0x2194..=0x21AA               // arrows
        | 0x231A..=0x23FA               // watches, media controls
        | 0x24C2
        | 0x25AA..=0x25FE               // geometric shapes
        | 0x2600..=0x27BF               // misc symbols & dingbats
        | 0x2934 | 0x2935
        | 0x2B00..=0x2BFF               // arrows, stars
        | 0x3030 | 0x303D | 0x3297 | 0x3299
        | 0x1F000..=0x1F02F             // mahjong
        | 0x1F0A0..=0x1F0FF             // playing cards
        | 0x1F100..=0x1F1FF             // enclosed alphanumerics & regional indicators
        | 0x1F200..=0x1F2FF
        | 0x1F300..=0x1F5FF             // misc symbols and pictographs
        | 0x1F600..=0x1F64F             // emoticons
        | 0x1F680..=0x1F6FF             // transport
        | 0x1F700..=0x1F77F
        | 0x1F900..=0x1F9FF             // supplemental symbols
        | 0x1FA00..=0x1FAFF             // extended-A
    )
}

/// Characters that only ever join or modify an emoji.
fn is_emoji_modifier(c: char) -> bool {
    matches!(c as u32,
        0x200D                          // zero-width joiner
        | 0xFE0E | 0xFE0F               // variation selectors
        | 0x20E3                        // combining enclosing keycap
        | 0xE0020..=0xE007F             // tag characters (subdivision flags)
        | 0x1F3FB..=0x1F3FF             // skin tone modifiers
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_plain_emoji() {
        assert_eq!(parse_emoji_arg("😀"), "😀");
        assert_eq!(parse_emoji_arg("🤖"), "🤖");
        assert_eq!(parse_emoji_arg("⭐"), "⭐");
        assert_eq!(parse_emoji_arg("❤️"), "❤️");
    }

    #[test]
    fn accepts_composed_emoji() {
        assert_eq!(parse_emoji_arg("👍🏽"), "👍🏽"); // skin tone
        assert_eq!(parse_emoji_arg("👨‍👩‍👧"), "👨‍👩‍👧"); // ZWJ sequence
        assert_eq!(parse_emoji_arg("🇩🇪"), "🇩🇪"); // flag
    }

    #[test]
    fn falls_back_for_non_emoji() {
        assert_eq!(parse_emoji_arg(""), DEFAULT_EMOJI);
        assert_eq!(parse_emoji_arg("   "), DEFAULT_EMOJI);
        assert_eq!(parse_emoji_arg("hello"), DEFAULT_EMOJI);
        assert_eq!(parse_emoji_arg("123"), DEFAULT_EMOJI);
        assert_eq!(parse_emoji_arg("ünïcödé"), DEFAULT_EMOJI);
        assert_eq!(parse_emoji_arg("привет"), DEFAULT_EMOJI);
    }

    #[test]
    fn uses_only_the_first_argument() {
        assert_eq!(parse_emoji_arg("😀 extra words"), "😀");
        assert_eq!(parse_emoji_arg("  😀  "), "😀");
        assert_eq!(parse_emoji_arg("word 😀"), DEFAULT_EMOJI);
    }
}
