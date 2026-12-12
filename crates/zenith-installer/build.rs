fn main() {
    #[cfg(feature = "gui")]
    {
        slint_build::compile("ui/installer.slint").expect("failed to compile installer.slint");
    }
}
