fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("dispatch-core {}", kernel::VERSION);
        return;
    }
    println!("dispatch-core {}", kernel::VERSION);
}
