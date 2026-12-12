fn main() -> Result<(), Box<dyn std::error::Error>> {
    let card = "proto/rchat/net/v1/card.proto";
    println!("cargo:rerun-if-changed={card}");
    prost_build::Config::new().compile_fds(protox::compile([card], ["proto"])?)?;
    Ok(())
}
