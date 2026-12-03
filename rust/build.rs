fn main() {
    #[cfg(feature = "gui")]
    slint_build::compile_with_config(
        "ui/settings.slint",
        slint_build::CompilerConfiguration::new().with_style("fluent".into()),
    )
    .expect("the settings window compiles");
}
