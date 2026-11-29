fn main() {
    let rows = vec![1_u32];
    let _ = rake_zgx::view!(<div>for row in rows { <div>{row}</div> }</div>);
}
