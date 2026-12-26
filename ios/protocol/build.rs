fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=proto/runner.proto");
    let mut config = tonic_prost_build::Config::new();
    config.protoc_executable(protoc_bin_vendored::protoc_bin_path()?);

    // Keep the client's local JSON shape, including absent accessibility fields.
    for message in [
        "Image",
        "Screen",
        "Viewport",
        "Keyboard",
        "Visibility",
        "Node",
        "Rect",
    ] {
        config.message_attribute(
            message,
            "#[derive(serde::Serialize)] #[serde(rename_all = \"camelCase\")]",
        );
    }
    for field in [
        "Image.viewport",
        "Screen.visibility",
        "Keyboard.frame",
        "Node.label",
        "Node.identifier",
        "Node.value",
        "Node.hittable",
        "Node.enabled",
        "Node.selected",
        "Node.editable",
        "Node.focused",
    ] {
        config.field_attribute(
            field,
            r#"#[serde(skip_serializing_if = "Option::is_none")]"#,
        );
    }
    tonic_prost_build::configure().compile_with_config(
        config,
        &["proto/runner.proto"],
        &["proto"],
    )?;
    Ok(())
}
