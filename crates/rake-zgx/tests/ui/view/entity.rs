fn main() {
    let state = String::new();
    let _ = rake::view!(zgx => <view entity={&state}/>);
}
