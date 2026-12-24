use rake::reactive::{Signal, signal};

fn handle(count: Signal<i32>) {
    let entity = Signal::entity(&count);
}
