// A clean read path. check-readonly must not report this file.
fn read(tag: i32) -> i32 {
    tag + 1
}
