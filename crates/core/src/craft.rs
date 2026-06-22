//! Shared craft/work vocabulary.
//!
//! Two heuristics depend on the same notion of "work/craft" language: inferring a
//! craft dimension from free text ([`crate::dimensions::propose_save`]) and
//! expanding work-related query tokens during Reading focus ranking
//! (`alma_server::view`). Both read this module so the vocabulary stays in one place.
//!
//! All terms are English and lowercase; detection lowercases the input before
//! matching, and matches are substring `contains` checks, so multi-word phrases
//! are preferred wherever a single word would be ambiguous (e.g. `shell script`
//! instead of `script`, which is a substring of `description`).

/// Terms that map free text to `craft.code_style`.
pub const CODE_STYLE_TERMS: &[&str] = &[
    "function",
    "functions",
    "short function",
    "small function",
    "readable",
    "readable code",
    "clean code",
    "naming",
    "descriptive name",
    "variable name",
    "early return",
    "guard clause",
    "deep nesting",
    "indentation",
    "line length",
    "self-documenting",
    "self documenting",
    "code comment",
    "concise code",
    "simple code",
    "dry principle",
    "keep it simple",
];

/// Terms that map free text to `craft.testing`.
pub const TESTING_TERMS: &[&str] = &[
    "unit test",
    "unit tests",
    "integration test",
    "integration tests",
    "end-to-end",
    "end to end",
    "e2e",
    "test coverage",
    "code coverage",
    "tdd",
    "test driven",
    "test-driven",
    "red green",
    "regression test",
    "snapshot test",
    "property test",
    "mock",
    "fixture",
    "fixtures",
    "assertion",
    "write tests",
    "test first",
    "tested",
];

/// Terms that map free text to `craft.automation`.
pub const AUTOMATION_TERMS: &[&str] = &[
    "automation",
    "automate",
    "automated",
    "automating",
    "scripting",
    "shell script",
    "python script",
    "pipeline",
    "ci/cd",
    "continuous integration",
    "continuous delivery",
    "cron job",
    "workflow",
    "single responsibility",
    "orchestration",
    "idempotent",
    " rust",
    "golang",
    "makefile",
    "dockerfile",
    "infrastructure as code",
    "devops",
];

/// Terms that map free text to `craft.standards`.
pub const STANDARDS_TERMS: &[&str] = &[
    "coding standard",
    "code standard",
    "coding standards",
    "code standards",
    "style guide",
    "lint",
    "linter",
    "linting",
    "ruff",
    "clippy",
    "eslint",
    "prettier",
    "formatter",
    "pep8",
    "pep 8",
    "code review",
    "convention",
    "conventions",
    "best practice",
    "best practices",
    "static analysis",
    "pre-commit",
];

/// Terms that map free text to `craft.decision_making`.
pub const DECISION_TERMS: &[&str] = &[
    "decide",
    "decides",
    "deciding",
    "decision",
    "decisions",
    "trade-off",
    "tradeoff",
    "trade off",
    "weigh the",
    "weighing",
    "pros and cons",
    "cost-benefit",
    "cost benefit",
    "data-driven decision",
    "gut feeling",
    "prioritize",
    "prioritise",
    "evaluate options",
    "risk and reward",
    "make the call",
];

/// Terms that map free text to `craft.communication`.
pub const COMMUNICATION_TERMS: &[&str] = &[
    "communication style",
    "communicate",
    "explain clearly",
    "explanation",
    "write-up",
    "writeup",
    "articulate",
    "async communication",
    "over-communicate",
    "documentation",
    "document decisions",
    "stand-up",
    "feedback style",
    "tone of writing",
];

/// Terms that map free text to `craft.methods`.
pub const METHODS_TERMS: &[&str] = &[
    "problem solving",
    "problem-solving",
    "approach problems",
    "iterate",
    "iteration",
    "prototype",
    "incremental",
    "small steps",
    "experiment",
    "break down the problem",
    "first draft",
    "work in progress",
];

/// Query tokens that signal the caller is asking about work/craft, used to boost
/// `craft.*` / `prefs.*` dimensions in focus ranking.
pub const WORK_QUERY_TERMS: &[&str] = &[
    "code",
    "coding",
    "test",
    "testing",
    "tdd",
    "craft",
    "style",
    "standard",
    "standards",
    "automation",
    "automate",
    "write",
    "function",
    "lint",
    "refactor",
    "architecture",
    "review",
    "naming",
    "performance",
    "debugging",
    "documentation",
    "deploy",
    "build",
];

/// Expands a single query token into the dimension leaves it should surface.
/// Returns an empty slice for tokens with no association. Targets are single
/// dimension segments because focus ranking tokenizes `layer.key` on
/// non-alphanumeric boundaries (so `craft.code_style` becomes `code` + `style`).
#[must_use]
pub fn query_aliases(token: &str) -> &'static [&'static str] {
    match token {
        "code" | "coding" => &["craft", "testing", "style", "standards", "methods"],
        "test" | "tests" | "testing" | "unit" | "tdd" => &["testing", "craft"],
        "automation" | "automate" | "automated" | "rust" | "golang" | "pipeline" => {
            &["automation", "craft"]
        }
        "function" | "functions" | "refactor" | "refactoring" => &["code", "style", "methods"],
        "standard" | "standards" | "lint" | "linting" | "pattern" | "patterns" | "convention"
        | "conventions" => &["standards", "craft"],
        "decision" | "decisions" | "decide" | "deciding" => &["decision", "making", "methods"],
        "communication" | "communicate" | "writing" => &["communication", "tone"],
        "tone" | "voice" => &["tone", "communication"],
        "value" | "values" => &["named", "values"],
        "avoid" | "avoids" | "dislike" | "dislikes" => &["avoid"],
        "structure" | "format" | "formatting" => &["structure", "format"],
        "interaction" | "behavior" | "behaviour" => &["interaction"],
        "role" | "profession" => &["role"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_aliases_expand_known_tokens() {
        assert!(query_aliases("code").contains(&"testing"));
        assert!(query_aliases("rust").contains(&"automation"));
        assert!(query_aliases("tone").contains(&"tone"));
        assert!(query_aliases("values").contains(&"named"));
        assert!(query_aliases("unknown").is_empty());
    }

    #[test]
    fn vocabulary_is_english_ascii_only() {
        let lists: &[&[&str]] = &[
            CODE_STYLE_TERMS,
            TESTING_TERMS,
            AUTOMATION_TERMS,
            STANDARDS_TERMS,
            DECISION_TERMS,
            COMMUNICATION_TERMS,
            METHODS_TERMS,
            WORK_QUERY_TERMS,
        ];
        for list in lists {
            for term in *list {
                assert!(term.is_ascii(), "non-ASCII craft term: {term:?}");
            }
        }
    }
}
