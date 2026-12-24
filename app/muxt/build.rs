fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    guic_build::build()?;
    Ok(())
}
