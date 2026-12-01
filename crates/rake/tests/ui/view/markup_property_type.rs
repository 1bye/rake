struct Card {
    header: String,
}

fn main() {
    let _ = rake::native_view! { <Card header={<h2>Profile</h2>}/> };
}
