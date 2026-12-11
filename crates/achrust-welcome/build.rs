fn main() {
    #[cfg(feature = "gui")]
    slint_build::compile("ui/welcome.slint").expect("failed to compile welcome.slint");
}
