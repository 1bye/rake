fn main() {
    let _ = rake::view!(zgx => <div>match value { x if x > 0 => { <p>"positive"</p> } _ => { <p>"other"</p> } }</div>);
}
