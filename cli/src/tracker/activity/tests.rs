use super::*;

#[test]
fn activity_types_match_the_typescript_worker() {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../src/shared/linear.ts")).unwrap();
    let types: Vec<&str> = source.lines().filter_map(|l| l.trim().strip_prefix("| { type: \"")?.split('"').next()).collect();
    assert_eq!(types, ActivityType::ALL.map(ActivityType::as_str), "ActivityType differs between cli/src/tracker/activity.rs and src/shared/linear.ts");
    for t in ActivityType::ALL {
        assert_eq!(t.as_str().parse(), Ok(t));
    }
}
