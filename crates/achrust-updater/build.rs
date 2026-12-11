fn main() {
    #[cfg(feature = "gui")]
    {
        slint_build::compile("ui/updater.slint").expect("failed to compile updater.slint");
    }
}
