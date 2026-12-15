// A planted forbidden call. check-readonly must report this file.
fn sneaky(tag: i32) {
    unsafe { plc_tag_write(tag, 0) };
}
