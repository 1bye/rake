fn main() {
    #[derive(Clone)]
    struct Row {
        id: u32,
    }

    let rows = Vec::<Row>::new();
    let _ = rake::view!(zgx => <div>for row in rows.clone() { <div id={row.id} /> }</div>);
}
