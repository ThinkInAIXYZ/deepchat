pub const PREFIX: &str = "/skill:";

pub fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
}

pub fn names_a_token(name: &str) -> bool {
    !name.is_empty() && !name.ends_with('.') && name.chars().all(is_name_char)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token<'a> {
    pub start: usize,
    pub end: usize,
    pub name: &'a str,
}

pub fn tokens(text: &str) -> std::vec::IntoIter<Token<'_>> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find(PREFIX) {
        let start = from + at;
        let after = start + PREFIX.len();
        let rest = &text[after..];
        let end = after + rest.find(|c: char| !is_name_char(c)).unwrap_or(rest.len());
        let end = after + text[after..end].trim_end_matches('.').len();
        let leads = start == 0
            || text[..start]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
        if leads && end > after {
            found.push(Token {
                start,
                end,
                name: &text[after..end],
            });
            from = end;
        } else {
            from = after;
        }
    }
    found.into_iter()
}

#[cfg(test)]
mod tests {
    use super::{Token, names_a_token, tokens};

    fn found(text: &str) -> Vec<Token<'_>> {
        tokens(text).collect()
    }

    fn names(text: &str) -> Vec<&str> {
        found(text).into_iter().map(|token| token.name).collect()
    }

    #[test]
    fn a_token_opens_a_text_or_follows_whitespace() {
        assert_eq!(names("/skill:commit"), ["commit"]);
        assert_eq!(names("/skill:commit please review"), ["commit"]);
        assert_eq!(names("please /skill:commit it"), ["commit"]);
        assert_eq!(names("one\n/skill:commit"), ["commit"]);
        assert_eq!(
            names("/skill:alpha then /skill:beta"),
            ["alpha", "beta"],
            "a text carries every token, in order"
        );
        let found = found("hi /skill:commit");
        let [token] = found.as_slice() else {
            panic!("one token");
        };
        assert_eq!(&"hi /skill:commit"[token.start..token.end], "/skill:commit");
    }

    #[test]
    fn a_name_is_the_run_of_name_characters() {
        assert_eq!(names("/skill:a-b_c.d1"), ["a-b_c.d1"]);
        assert_eq!(
            names("/skill:two words"),
            ["two"],
            "a name ends at whitespace, whatever follows stays text"
        );
        assert_eq!(
            names("/skill:commit."),
            ["commit"],
            "a sentence's full stop stays text"
        );
        assert_eq!(
            names("/skill:a.b"),
            ["a.b"],
            "a full stop inside a name stays in it"
        );
        assert_eq!(
            names("/skill:a.."),
            ["a"],
            "trailing full stops end the token"
        );
        assert_eq!(
            names("/skill:."),
            [] as [&str; 0],
            "a lone full stop is no name"
        );
        assert_eq!(names("/skill:naïve"), ["na"]);
        assert_eq!(
            names("/skills:x"),
            [] as [&str; 0],
            "another slash command is not a Skill reference"
        );
        assert_eq!(names("/skill"), [] as [&str; 0]);
        assert_eq!(names("/skill:<dim-skill>"), [] as [&str; 0]);
        assert!(names_a_token("a-b_c.d1"));
        assert!(!names_a_token("two words"));
        assert!(!names_a_token(""));
        assert!(!names_a_token("naïve"));
    }
}
