#[test]
fn unsupported_view_constructs_fail_to_compile() {
    trybuild::TestCases::new().compile_fail("tests/ui/view/*.rs");
}
