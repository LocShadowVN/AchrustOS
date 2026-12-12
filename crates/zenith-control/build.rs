fn main() {
    #[cfg(feature = "gui")]
    {
        slint_build::compile("ui/control.slint").expect("failed to compile control.slint");
    }
}
