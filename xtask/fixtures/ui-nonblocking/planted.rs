// Planted fixture for `cargo xtask check-ui-nonblocking`. Not compiled.
fn draw(app: &mut App) {
    let rows = app.events.recv();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let text = std::fs::read_to_string("settings.toml");
    app.worker.join();
}
// The scanner ignores comments, so this line is not reported:
// app.events.recv(); std::thread::sleep(d);
