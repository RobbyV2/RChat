use rchat_client::{Client, Commands, Context, EventHandler, Result, Secret, Subscriptions};

struct Echo;

impl EventHandler for Echo {
    async fn on_ready(&mut self) -> Result<()> {
        println!("Ready");
        Ok(())
    }

    async fn on_command(&mut self, ctx: Context) -> Result<()> {
        if ctx.name == "echo" && !ctx.args.is_empty() {
            ctx.reply(&format!("Echo: {}", ctx.args.join(" "))).await?;
        }
        Ok(())
    }

    async fn on_error(&mut self, error: rchat_client::Error) {
        eprintln!("{error}");
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let client = Client::builder(std::env::var("RCHAT_URL")?)
        .token(Secret::new(std::env::var("RCHAT_TOKEN")?))
        .build()?;
    let mut events = client
        .events(
            Subscriptions::default()
                .subscribe(std::env::var("RCHAT_SERVER_NAME").unwrap_or_else(|_| "rchat".into())),
        )
        .await?;
    events.run(&mut Echo, &Commands::new("!")).await;
    Ok(())
}
