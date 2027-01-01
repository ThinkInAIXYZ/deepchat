use super::*;

const OLD: &str = "## User Rules\n- [R1] Never deploy";

fn merge(old: &str, draft: &str, budget: f64) -> String {
    let mut sections = Sections::parse(draft);
    sections.carry(&Sections::parse(old), budget, &[]);
    sections.render()
}

fn check(old: &str, draft: &str, expected: &str) {
    let saved = merge(old, draft, 32_000.);
    assert_eq!(saved, expected, "{old:?}\n{draft:?}");
    assert_eq!(merge(&saved, &saved, 32_000.), saved);
    assert_eq!(merge(&saved, draft, 32_000.), saved);
}

#[test]
fn only_the_final_withdrawal_list_can_remove_old_items() {
    for pad in ["\t", " \t", "  ", "    "] {
        let sample = format!("## Completed Work\n{pad}## Withdrawn\n{pad}R1");
        check(OLD, &sample, &format!("{OLD}\n\n{sample}"));
    }
    check(
        OLD,
        "## User Rules\n\t- [R1] Never deploy",
        "## User Rules\n- [R2] - [R1] Never deploy\n- [R1] Never deploy",
    );
    check(
        OLD,
        "## Completed Work\n```md\n## Withdrawn\nR1\n```",
        &format!("{OLD}\n\n## Completed Work\n```md\n  ## Withdrawn\nR1\n```"),
    );
    check(
        OLD,
        "## User Rules\nNone.\n## Withdrawn\nR1\n## Completed Work\nready",
        "## User Rules\n- [R2] ## Withdrawn\n  R1\n- [R1] Never deploy\n\n## Completed Work\nready",
    );
    check(
        OLD,
        "## Completed Work\n## Withdrawn\nR1\n## Withdrawn\nNone.",
        &format!("{OLD}\n\n## Completed Work\n  ## Withdrawn\nR1"),
    );
    check(
        OLD,
        "## User Rules\n[R2] ~~~sh\nx\n~~~\n## Withdrawn\nR1",
        "## User Rules\n- [R2] ~~~sh\n  x\n  ~~~",
    );
    check(
        OLD,
        "## User Rules\n- [R1] Never deploy\n## Withdrawn\nR1",
        "## User Rules\n- [R2] Never deploy",
    );
    check(
        "## User Rules\n- [R1] a\n- [R2] b\n- [R3] c\n## Key Paths\n- [P1] here\n- [P2] there\n## Ruled-Out Approaches\n- [F1] retry\n- [F2] wait",
        "## User Rules\nNone.\r\n## Key Paths\nNone.\n## Ruled-Out Approaches\nNone.\n # 7) withdrawn:\r\n- R1 replaced by R3\r\n* [R2], p1，F1\n1. [F2]: user request\nbecause of P2",
        "## User Rules\n- [R3] c\n\n## Key Paths\n- [P2] there\n\n## Ruled-Out Approaches\nNone.",
    );
}

#[test]
fn ordered_fences_close_before_the_next_section_and_keep_nested_examples() {
    for marker in ["- ", "1. ", "10. ", "100) ", "-\t"] {
        let width = if marker == "-\t" { 4 } else { marker.len() };
        let pad = " ".repeat(width);
        for id in ["", "[R2] "] {
            for fence in ["```", "~~~"] {
                let start = format!("{marker}{id}{fence}sh");
                let body = format!("{start}\n{pad}echo hi\n{pad}{fence}");
                check(
                    OLD,
                    &format!(
                        "## User Rules\n{body}\n## Key Paths\nNone.\n## Completed Work\n{body}\n## Withdrawn\nR1"
                    ),
                    &format!(
                        "## User Rules\n- [R2] {fence}sh\n  echo hi\n  {fence}\n\n## Key Paths\nNone.\n\n## Completed Work\n{body}"
                    ),
                );
                let inner = " ".repeat(4);
                check(
                    OLD,
                    &format!(
                        "## User Rules\n{start}\n{pad}{inner}{fence}\n- nested\n{pad}{fence}\n- [R3] Sign\n## Withdrawn\nR1"
                    ),
                    &format!(
                        "## User Rules\n- [R{}] {fence}sh\n{pad}{inner}  {fence}\n  - nested\n  {pad}{fence}\n- [R3] Sign",
                        if id.is_empty() { 4 } else { 2 }
                    ),
                );
            }
        }
    }
    check(
        "",
        "## User Rules\n- Example\n```yaml\n- a\n- b\n```\n- Sign",
        "## User Rules\n- [R1] Example\n  ```yaml\n  - a\n  - b\n  ```\n- [R2] Sign",
    );
    check(
        OLD,
        "## User Rules\n- ~~~\n- Sign\n- [R3] Other\n  ~~~",
        "## User Rules\n- [R4] ~~~\n- [R5] Sign\n- [R3] Other\n  ~~~\n- [R1] Never deploy",
    );
}

#[test]
fn the_first_heading_wins_even_inside_an_example() {
    let example = "## User Rules\n - [R2] Example\n ~~~md\n    ~~~\n## Next Step\n    ~~~\n ~~~\n - [R3] Keep API";
    check(
        OLD,
        example,
        "## Next Step\n    ~~~\n ~~~\n - [R3] Keep API\n\n## User Rules\n- [R2] Example\n  ~~~md\n     ~~~\n- [R1] Never deploy",
    );
    check(
        OLD,
        &format!("## Next Step\nGo\n{example}"),
        "## Next Step\nGo\n\n## User Rules\n- [R2] Example\n   ~~~md\n      ~~~\n  ## Next Step\n      ~~~\n   ~~~\n- [R3] Keep API\n- [R1] Never deploy",
    );
    let prior = format!("{OLD}\n\n## Completed Work\n```md\n## User Rules\n- [R2] Fake\n```");
    check(&prior, "## User Rules\nNone.\n## Withdrawn\nNone.", OLD);
    check("", &prior, &prior.replace("md\n##", "md\n  ##"));
    check(
        "",
        "preface\n## Current Task\nship\n## Current Task\nlater\n## User Rules\n- Keep",
        "preface\n\n## Current Task\nship\n  ## Current Task\nlater\n\n## User Rules\n- [R1] Keep",
    );
}

#[test]
fn repeated_withdrawals_never_switch_to_another_rule_with_the_same_first_line() {
    for tail in ["", "  except on Friday", "  - production"] {
        let old = format!("{OLD}\n- [R2] Never deploy\n{tail}");
        check(&old, "## User Rules\nNone.\n## Withdrawn\nR2", OLD);
    }
    check(
        &format!("{OLD}\n- [R2] Use production"),
        "## User Rules\nNone.\n## Withdrawn\nR1\n  Use production",
        "## User Rules\n- [R2] Use production",
    );
    let old = "## User Rules\n- [R1] A\n  - x\n- [R2] Sign";
    let active = (3..=17)
        .map(|i| format!("\n- [R{i}] active {i}"))
        .collect::<String>();
    for draft in [
        "## User Rules\nNone.".to_owned(),
        format!("## User Rules{active}"),
    ] {
        let expected = format!("{}\n- [R2] Sign", draft.trim_end_matches("\nNone."));
        check(old, &format!("{draft}\n## Withdrawn\nR1"), &expected);
        check(&expected, "## Withdrawn\nR1", &expected);
    }
}

#[test]
fn moved_numbers_suspend_only_their_list_and_all_listed_ids_stay_reserved() {
    check(
        "## User Rules\n- [R1] Use staging\n- [R2] Keep API\n- [R3] Never deploy\n## Key Paths\n- [P1] src",
        "## User Rules\n- [R1] Keep API\n## Key Paths\nNone.\n## Withdrawn\nR3 P1",
        "## User Rules\n- [R1] Keep API\n- [R4] Use staging\n- [R5] Never deploy\n\n## Key Paths\nNone.",
    );
    let saved = "## User Rules\n- [R2] Never deploy\n- [R4] Keep API";
    check(
        "## User Rules\n- [R1] Use staging\n- [R2] Keep API",
        "## User Rules\n- [R2] Never deploy\n## Withdrawn\nR1, R3",
        saved,
    );
    check(saved, "## Withdrawn\nR1, R3", saved);
    check(
        "## User Rules\n- [R1] Use port 3000",
        "## User Rules\n- [R1] Use port 4000\n## Withdrawn\nNone.",
        "## User Rules\n- [R1] Use port 4000\n- [R2] Use port 3000",
    );
    check(
        "## User Rules\n- Keep\n- [R1] Use staging\n- [R1] No deploy",
        "## User Rules\n- Keep\n- [R5] Sign\n## Withdrawn\nR1",
        "## User Rules\n- [R2] Keep\n- [R5] Sign\n- [R3] No deploy",
    );
    check(
        OLD,
        "## User Rules\n- [R999999] z\n- [R1000000] literal\n## Withdrawn\nR1000000",
        "## User Rules\n- [R999999] z\n- [R2] [R1000000] literal\n- [R1] Never deploy",
    );
}

#[test]
fn whole_omissions_get_space_before_rewrites_but_keep_their_order() {
    let text = "x".repeat(750);
    let old = format!("## User Rules\n- [R1] {text}\n- [R2] Never deploy");
    let draft = format!("## User Rules\n- [R1] {text}.");
    check(
        &old,
        &format!("{draft}\n## Withdrawn\nNone."),
        &format!("{draft}\n- [R2] Never deploy"),
    );
    let long = format!(
        "## User Rules\n- [R1] Config\n  {}\n- [R2] Sign",
        "界".repeat(512)
    );
    check(&long, "## User Rules\nNone.", "## User Rules\n- [R2] Sign");
    let active = (2..=17)
        .map(|i| format!("\n- [R{i}] active {i}"))
        .collect::<String>();
    let full = format!("## User Rules{active}");
    check(OLD, &full, &full);
    let ids = (2..=15)
        .map(|n| format!("R{n}"))
        .collect::<Vec<_>>()
        .join(", ");
    let remaining = "## User Rules\n- [R16] active 16\n- [R17] active 17";
    check(
        &full,
        &format!("{remaining}\n## Withdrawn\n{ids}"),
        remaining,
    );
    for marker in ["", "[R1] ", "- [R1] "] {
        let old = format!("## User Rules\n{marker}Never deploy to\n  - [R8] prod\n  - [R9] stage");
        let pad = if marker.is_empty() { "    " } else { "  " };
        let draft = full.trim_end_matches("\n- [R17] active 17");
        check(
            &old,
            draft,
            &format!("{draft}\n- [R1] Never deploy to\n{pad}- [R8] prod\n{pad}- [R9] stage"),
        );
    }
}

fn random() -> impl FnMut(usize) -> usize {
    let mut state = 0x16e6_ea83_051b_a0a9_u64;
    move |bound| {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = state;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((value ^ (value >> 31)) % bound as u64) as usize
    }
}

#[test]
fn generated_drafts_keep_all_lines_and_only_remove_listed_items() {
    let mut pick = random();
    let mut unique = HashSet::new();
    while unique.len() < 4096 {
        let (title, prefix) = [
            ("User Rules", 'R'),
            ("Key Paths", 'P'),
            ("Ruled-Out Approaches", 'F'),
        ][pick(3)];
        let mut old = format!("## {title}");
        let mut draft = old.clone();
        let mut copied = HashSet::new();
        let mut moved = false;
        let mut required = Vec::new();
        let mut listed = HashSet::new();
        let mut list = String::from("## Withdrawn");
        for id in 1..=4 {
            let original = format!("old-{id}!");
            old.push_str(&format!("\n- [{prefix}{id}] {original}"));
            if pick(3) == 0 {
                let new = if pick(3) == 0 { 1 + pick(5) } else { id };
                moved |= new <= 4 && id != new;
                draft.push_str(&format!("\n- [{prefix}{new}] {original}"));
                copied.insert(id);
            }
            if pick(2) == 0 {
                listed.insert(id);
                list.push_str(&match pick(4) {
                    0 => format!("\n- [{prefix}{id}]"),
                    1 => format!("\n{prefix}{id} replaced by {prefix}1"),
                    2 => format!("\n　1.　{prefix}{id}，　{prefix}7"),
                    _ => format!("\n* {prefix}{id}"),
                });
            }
        }
        draft.push_str(&format!("\n- [{prefix}8] Examples"));
        for i in 0..1 + pick(6) {
            let pad = ["", " ", "  ", "   ", "    ", "\t", " \t"][pick(7)];
            let marker = ["", "- ", "+ ", "1. ", "10. ", "-\t", "*     "][pick(7)];
            let id = if pick(2) == 0 {
                String::new()
            } else {
                format!("[{prefix}{}] ", 1 + pick(6))
            };
            let word = ["a", "b", "例", "```sh", "~~~", "`~~~`", "## User Rules"][pick(7)];
            let tag = format!("{word} tag{i}!");
            draft.push_str(&format!("\n{pad}{marker}{id}{tag}"));
            required.push(tag);
            match pick(6) {
                0 => draft.push_str(&format!("\n{pad}~~~")),
                1 => draft.push_str(&format!("\n## {title}")),
                2 => draft.push_str("\n\n"),
                3 => draft.push_str("\n  ## Next Step"),
                _ => (),
            }
        }
        match pick(6) {
            0 => draft.push_str(&format!("\n## Completed Work\n```md\n{list}\n```")),
            1 => draft.push_str(&format!("\n{list}\n## Completed Work\nready")),
            2 => draft.push_str(&format!("\n## Completed Work\n\t{list}")),
            _ => draft.push_str(&format!("\n{list}")),
        }
        if !unique.insert(draft.clone()) {
            continue;
        }
        let real = draft.ends_with(&format!("\n{list}"));
        let saved = merge(&old, &draft, 200_000.);
        for tag in required {
            assert!(saved.contains(&tag), "{tag}\n{draft}\n{saved}");
        }
        if !real {
            assert!(saved.contains("## Withdrawn"), "{draft}\n{saved}");
        }
        for id in 1..=4 {
            let gone = real && listed.contains(&id) && !copied.contains(&id) && !moved;
            assert_eq!(
                saved.contains(&format!("old-{id}!")),
                !gone,
                "{old}\n{draft}\n{saved}"
            );
            if real && listed.contains(&id) {
                assert!(
                    !saved.contains(&format!("\n- [{prefix}{id}] ")),
                    "{draft}\n{saved}"
                );
            }
        }
        assert_eq!(merge(&saved, &saved, 200_000.), saved, "{draft}");
        assert_eq!(merge(&saved, &draft, 200_000.), saved, "{draft}");
        if real {
            assert_eq!(merge(&saved, &list, 200_000.), saved, "{draft}");
        }
    }
}

#[test]
fn generated_limits_apply_to_whole_omissions_in_previous_order() {
    let mut pick = random();
    for _ in 0..512 {
        let (title, prefix, limit, percent) = [
            ("User Rules", 'R', 16, 40),
            ("Key Paths", 'P', 24, 25),
            ("Ruled-Out Approaches", 'F', 12, 35),
        ][pick(3)];
        let budget = [8_000usize, 32_000, 200_000][pick(3)];
        let allowance = (budget * 3 / 100).min(4096) * 4 * percent / 100;
        let mut old = format!("## {title}");
        let mut active = old.clone();
        let mut retained = Vec::new();
        let mut reused = HashSet::new();
        let mut listed = HashSet::new();
        let mut ledger = String::from("## Withdrawn");
        for id in 1..=30 {
            let text = format!("old-{id}!\n  - {}", "文".repeat(1 + pick(180)));
            old.push_str(&format!("\n- [{prefix}{id}] {text}"));
            if pick(3) == 0 {
                let replacement = format!("new-{id}!");
                active.push_str(&format!("\n- [{prefix}{id}] {replacement}"));
                reused.insert(id);
            }
            if pick(5) == 0 {
                listed.insert(id);
                ledger.push_str(&format!("\n{prefix}{id}"));
            }
            retained.push((id, text));
        }
        let mut next = 31;
        let mut expected = String::new();
        for id in 1..=30 {
            if reused.contains(&id) {
                let number = if listed.contains(&id) {
                    next += 1;
                    next - 1
                } else {
                    id
                };
                expected.push_str(&format!("- [{prefix}{number}] new-{id}!\n"));
            }
        }
        let mut left = allowance.saturating_sub(expected.len());
        let mut wanted = Vec::new();
        for replaced in [false, true] {
            for (id, text) in &retained {
                if listed.contains(id) || reused.contains(id) != replaced {
                    continue;
                }
                let number = if replaced { next } else { *id };
                let line = format!("- [{prefix}{number}] {text}\n");
                if left >= line.len() && reused.len() + wanted.len() < limit {
                    left -= line.len();
                    next += usize::from(replaced);
                    wanted.push((*id, line));
                }
            }
        }
        wanted.sort();
        for (_, line) in wanted {
            expected.push_str(&line);
        }
        let draft = format!("{active}\n{ledger}");
        let saved = merge(&old, &draft, budget as f64);
        assert_eq!(
            saved,
            format!("## {title}\n{}", expected.trim_end()),
            "{draft}"
        );
        assert_eq!(merge(&saved, &draft, budget as f64), saved);
        assert_eq!(merge(&saved, &saved, budget as f64), saved);
    }
}

#[test]
fn carry_uses_the_rendered_byte_length_including_ids_and_newlines() {
    let old = format!(
        "## User Rules\n- [R1] config\n  ~~~\n  {}\n  ~~~\n- [R2] Never push",
        "x".repeat(600)
    );
    let draft = "## User Rules\n- [R3] API";
    assert_eq!(
        merge(&old, draft, 800.),
        format!("{draft}\n- [R2] Never push")
    );
    for (budget, limit) in [(800., 38), (8_000., 384), (32_000., 1536)] {
        for (new, prior) in [
            ("- [R3] API", "- [R4] "),
            ("- [R9] API", "- [R10] "),
            ("- [R99] API", "- [R100] "),
        ] {
            let draft = format!("## User Rules\n{new}");
            let id = new.split_whitespace().nth(1).unwrap();
            let text = "x".repeat(limit - new.len() - prior.len() - 2);
            let old = format!("## User Rules\n- {id} {text}");
            let expected = format!("{draft}\n{prior}{text}");
            assert_eq!(merge(&old, &draft, budget), expected);
            assert_eq!(merge(&format!("{old}x"), &draft, budget), draft);
        }
    }
}

#[test]
fn repairs_cannot_restore_withdrawn_text_under_a_different_number() {
    let mut draft = Sections::parse("## Current Task\nship\n## Withdrawn\nR1, P1");
    draft.carry(
        &Sections::parse(&format!("{OLD}\n## Key Paths\n- [P1] old.rs")),
        32_000.,
        &[],
    );
    draft.fill(
        Sections::parse(
            "## User Rules\n- [R8] Never deploy\n## Key Paths\n- old.rs\n- [P1] new.rs",
        ),
        32_000.,
    );
    assert_eq!(
        draft.render(),
        "## Current Task\nship\n\n## User Rules\nNone.\n\n## Key Paths\n- [P2] new.rs"
    );
    assert_eq!(
        draft.missing(),
        ["Next Step", "Ruled-Out Approaches", "Completed Work"]
    );
}

#[test]
fn withdrawals_accept_ideographic_spaces_before_and_between_ids() {
    check(
        "## User Rules\n- [R1] a\n- [R2] b\n- [R3] c\n- [R4] d",
        "## User Rules\nNone.\n## Withdrawn\n　R1，　R2\n-　R3　R4",
        "## User Rules\nNone.",
    );
}

#[test]
fn item_labels_do_not_deepen_the_fence_container() {
    check(
        "",
        "## User Rules\n10. [R2] ~~~sh\n        ~~~\n- nested\n        ~~~\n    ~~~",
        "## User Rules\n- [R2] ~~~sh\n          ~~~\n  - nested\n          ~~~\n      ~~~",
    );
}

#[test]
fn generated_path_recovery_and_repairs_respect_primary_withdrawals() {
    let mut pick = random();
    for _ in 0..512 {
        let id = 1 + pick(120);
        let path = format!("src/{}.rs", pick(500));
        let old = Sections::parse(&format!(
            "## User Rules\n- [R{id}] Never deploy\n## Key Paths\n- [P{id}] {path}"
        ));
        let mut draft = Sections::parse(&format!(
            "## Current Task\nship\n## Withdrawn\n　P{id}，　R{id}"
        ));
        let mut paths = vec![path.clone()];
        let extra = pick(2) == 1;
        if extra {
            paths.push("src/new.rs".into());
        }
        let recover = pick(2) == 1;
        draft.carry(&old, 32_000., if recover { &paths } else { &[] });
        if recover {
            assert!(!draft.missing().contains(&"Key Paths"));
        }
        let more = if extra { "\n- src/new.rs" } else { "" };
        let change = pick(2) == 1;
        let rule = if change {
            format!("\n- [R{id}] Never deploy to prod")
        } else {
            String::new()
        };
        let reply = format!(
            "## User Rules\n- [R{}] Never deploy{rule}\n## Key Paths\n- [P{id}] {path}{more}\n## Withdrawn\nR{}",
            id + 1,
            id + 1
        );
        draft.fill(Sections::parse(&reply), 32_000.);
        let rules = if change {
            format!("- [R{}] Never deploy to prod", id + 1)
        } else {
            "None.".to_owned()
        };
        let paths = if extra {
            format!("- [P{}] src/new.rs", id + 1)
        } else {
            "None.".to_owned()
        };
        let expected =
            format!("## Current Task\nship\n\n## User Rules\n{rules}\n\n## Key Paths\n{paths}");
        assert_eq!(draft.render(), expected, "{reply}");
        assert_eq!(
            draft.missing(),
            ["Next Step", "Ruled-Out Approaches", "Completed Work"]
        );
        assert_eq!(merge(&expected, &expected, 32_000.), expected);
    }
}
