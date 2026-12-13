use shell_syntax::Span;

#[test]
fn public_span_api() {
    let input = "ls -la";
    let sp = Span::new(3, 6);
    assert_eq!(sp.len(), 3);
    assert_eq!(sp.slice(input), Some("-la"));
}
