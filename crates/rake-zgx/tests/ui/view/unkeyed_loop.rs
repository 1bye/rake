fn main() {
    let rows = vec![1_u32];
    let _ = rake::view!(zgx => <div>for row in rows { <div>{row}</div> }</div>);
}
