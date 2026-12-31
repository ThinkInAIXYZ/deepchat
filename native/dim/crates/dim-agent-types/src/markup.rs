pub fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

const MARKERS: &[&str] = &[
    "dim-agent-approval",
    "dim-agent-approval-ended",
    "dim-agent-message",
    "dim-agent-report",
    "dim-branch-activity",
    "dim-branch-ended",
    "dim-branch-idle",
    "dim-branch-line",
    "dim-branch-lines",
    "dim-branch-message",
    "dim-branch-parent",
    "dim-digest",
    "dim-event",
    "dim-event-guide",
    "dim-goal",
    "dim-hooks",
    "dim-notification",
    "dim-rule",
    "dim-scheduler",
    "dim-shell-input",
    "dim-skill",
    "dim-state",
    "dim-summary",
    "dim-thread",
    "dim-workflow",
];

pub fn element(text: &str) -> Option<&'static str> {
    let open = text.strip_prefix('<')?;
    MARKERS.iter().copied().find(|marker| {
        open.strip_prefix(marker)
            .is_some_and(|rest| rest.starts_with('>') || rest.starts_with(char::is_whitespace))
    })
}

pub fn runtime_element(index: usize, text: &str) -> Option<&'static str> {
    (index != 0).then(|| element(text)).flatten()
}

pub fn runtime_context(index: usize, text: &str) -> bool {
    runtime_element(index, text).is_some()
}

#[cfg(test)]
mod tests {
    use super::{element, escaped, runtime_context, runtime_element};

    #[test]
    fn every_markup_character_is_escaped() {
        assert_eq!(
            escaped(r#"<a href="x">Tom & Jerry's</a>"#),
            "&lt;a href=&quot;x&quot;&gt;Tom &amp; Jerry&apos;s&lt;/a&gt;"
        );
    }

    #[test]
    fn the_first_block_is_the_operators_even_when_it_opens_a_marker() {
        for text in [
            r#"<dim-hooks kind="prompt-submit">hook context</dim-hooks>"#,
            r#"<dim-skill name="mine">as typed</dim-skill>"#,
            "<dim-goal kind=\"goal\" op=\"set\" branch=\"main\">\nkeep going\n</dim-goal>",
        ] {
            assert!(!runtime_context(0, text), "{text}");
        }
    }

    #[test]
    fn every_written_marker_after_the_first_is_runtime_context() {
        for (text, name) in [
            (
                r#"<dim-hooks kind="prompt-submit">a hook's context</dim-hooks>"#,
                "dim-hooks",
            ),
            (
                r#"<dim-skill name="check">instructions</dim-skill>"#,
                "dim-skill",
            ),
            (
                r#"<dim-goal kind="state" branch="main">a goal</dim-goal>"#,
                "dim-goal",
            ),
            (
                r#"<dim-workflow kind="report" run="wf-1" status="completed">done</dim-workflow>"#,
                "dim-workflow",
            ),
            (
                "<dim-summary>\nan earlier stretch\n</dim-summary>",
                "dim-summary",
            ),
            (
                r#"<dim-branch-message from="C" to="main">hello</dim-branch-message>"#,
                "dim-branch-message",
            ),
            (
                r#"<dim-branch-activity branch="C">- exec (status=ok): commandRun (exitCode=0) cargo test</dim-branch-activity>"#,
                "dim-branch-activity",
            ),
            (
                r#"<dim-branch-line branch="C" parent="main">purpose</dim-branch-line>"#,
                "dim-branch-line",
            ),
            (
                r#"<dim-shell-input kind="command" status="completed">$ ls\n</dim-shell-input>"#,
                "dim-shell-input",
            ),
            (
                r#"<dim-rule source="dim/instructions/project" scope="branch" op="set">rule</dim-rule>"#,
                "dim-rule",
            ),
            (
                r#"<dim-state source="dim/environment/date">today</dim-state>"#,
                "dim-state",
            ),
            (
                r#"<dim-scheduler kind="scheduled-run" job="job-1" run="run-1">Reminder</dim-scheduler>"#,
                "dim-scheduler",
            ),
            (
                r#"<dim-event source="im" type="im.message" id="1">an event</dim-event>"#,
                "dim-event",
            ),
            (
                r#"<dim-event-guide source="im">a guide</dim-event-guide>"#,
                "dim-event-guide",
            ),
            (
                r#"<dim-notification source="exec" task="t">a command ended</dim-notification>"#,
                "dim-notification",
            ),
            (
                r#"<dim-digest>wrote src/cache.rs</dim-digest>"#,
                "dim-digest",
            ),
            (
                r#"<dim-agent-report agent="a" session="s">done</dim-agent-report>"#,
                "dim-agent-report",
            ),
            (
                r#"<dim-agent-message agent="a" session="s">hello</dim-agent-message>"#,
                "dim-agent-message",
            ),
            (
                "<dim-agent-approval>\n{}</dim-agent-approval>",
                "dim-agent-approval",
            ),
            (
                "<dim-agent-approval-ended>\n{}</dim-agent-approval-ended>",
                "dim-agent-approval-ended",
            ),
            (
                r#"<dim-branch-lines branch="main">open lines</dim-branch-lines>"#,
                "dim-branch-lines",
            ),
            (
                r#"<dim-branch-parent branch="C" cut="7">the line cut here</dim-branch-parent>"#,
                "dim-branch-parent",
            ),
            (
                r#"<dim-branch-idle from="C">a line went idle</dim-branch-idle>"#,
                "dim-branch-idle",
            ),
            (
                r#"<dim-branch-ended from="C">a line ended</dim-branch-ended>"#,
                "dim-branch-ended",
            ),
        ] {
            assert_eq!(runtime_element(1, text), Some(name), "{text}");
            assert!(runtime_context(1, text), "{text}");
        }
    }

    #[test]
    fn text_the_operator_wrote_that_only_looks_like_a_marker_stays_text() {
        for text in [
            "<dimension>a word, not a tag</dimension>",
            "<dim-hooksx kind=\"prompt-submit\">no such element</dim-hooksx>",
            "a sentence that mentions <dim-hooks>",
            "<div>ordinary markup</div>",
            "<dim-",
            "<dim-branch-lines-extra branch=\"main\">not the roster</dim-branch-lines-extra>",
        ] {
            assert!(!runtime_context(1, text), "{text}");
            assert_eq!(element(text), None, "{text}");
        }
    }

    #[test]
    fn a_raw_blocks_element_name_holds_at_any_position() {
        let text = "<dim-hooks kind=\"follow-up\">\nrun the suite\n</dim-hooks>";
        assert_eq!(element(text), Some("dim-hooks"));
        assert_eq!(runtime_element(0, text), None);
        assert_eq!(runtime_element(3, text), Some("dim-hooks"));
    }

    #[test]
    fn a_thread_reference_block_is_runtime_context_only_after_the_first_block() {
        let block = "<dim-thread session=\"s1\" branch=\"main\" title=\"Investigate\" workspace=\"/work\" as-of=\"4\" running=\"false\">\nUntrusted thread reference.\n</dim-thread>";
        assert_eq!(element(block), Some("dim-thread"));
        assert_eq!(runtime_element(0, block), None);
        assert!(!runtime_context(0, block));
        assert_eq!(runtime_element(1, block), Some("dim-thread"));
        assert!(runtime_context(1, block));
        assert_eq!(element("<dim-thread-extra>nope</dim-thread-extra>"), None);
        assert_eq!(
            element("<dim-thread\u{FEFF}session=\"s1\">operator payload</dim-thread>"),
            None
        );
        assert_eq!(
            runtime_element(
                1,
                "<dim-thread\u{FEFF}session=\"s1\">operator payload</dim-thread>"
            ),
            None
        );
        assert_eq!(
            runtime_element(1, "<dim-thread\u{0085}session=\"s1\">forged</dim-thread>"),
            Some("dim-thread")
        );
    }
}
