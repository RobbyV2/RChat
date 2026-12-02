#[cfg(any(target_os = "android", target_os = "ios"))]
mod mobile {
    use serde::{Deserialize, Serialize, de::DeserializeOwned};
    use tauri::{
        AppHandle, Manager, Runtime,
        plugin::{Builder, PluginHandle, TauriPlugin},
    };

    #[cfg(target_os = "ios")]
    tauri::ios_plugin_binding!(init_plugin_rchat_push);

    struct Driver<R: Runtime>(PluginHandle<R>);
    #[derive(Serialize, Deserialize)]
    struct Application {
        provider: String,
        application: Option<String>,
    }
    #[derive(Serialize, Deserialize)]
    struct Device {
        device: String,
    }
    #[derive(Serialize, Deserialize)]
    struct Token {
        token: String,
    }
    #[derive(Serialize, Deserialize)]
    struct Open {
        device: Option<String>,
        path: Option<String>,
    }
    #[derive(Serialize, Deserialize)]
    struct Display {
        device: String,
        enabled: bool,
        previews: bool,
        sound: bool,
    }
    #[derive(Serialize, Deserialize)]
    struct Read {
        device: String,
        scopes: std::collections::BTreeMap<String, i64>,
    }
    async fn invoke<R: Runtime, T: DeserializeOwned>(
        app: AppHandle<R>,
        name: &str,
        args: impl Serialize,
    ) -> Result<T, String> {
        app.state::<Driver<R>>()
            .0
            .run_mobile_plugin_async(name, args)
            .await
            .map_err(|error| error.to_string())
    }

    #[tauri::command]
    async fn application<R: Runtime>(app: AppHandle<R>) -> Result<Application, String> {
        invoke(app, "application", ()).await
    }
    #[tauri::command]
    async fn token<R: Runtime>(app: AppHandle<R>, device: String) -> Result<Token, String> {
        invoke(app, "token", Device { device }).await
    }
    #[tauri::command]
    async fn display<R: Runtime>(app: AppHandle<R>, settings: Display) -> Result<(), String> {
        invoke(app, "display", settings).await
    }
    #[tauri::command]
    async fn take_open<R: Runtime>(app: AppHandle<R>) -> Result<Open, String> {
        invoke(app, "takeOpen", ()).await
    }
    #[tauri::command]
    async fn read<R: Runtime>(app: AppHandle<R>, marks: Read) -> Result<(), String> {
        invoke(app, "read", marks).await
    }
    pub fn init<R: Runtime>() -> TauriPlugin<R> {
        Builder::new("rchat-push")
            .invoke_handler(tauri::generate_handler![
                application,
                token,
                display,
                take_open,
                read
            ])
            .setup(|app, api| {
                #[cfg(target_os = "android")]
                let handle =
                    api.register_android_plugin("io.github.robbyv2.rchat.push", "PushPlugin")?;
                #[cfg(target_os = "ios")]
                let handle = api.register_ios_plugin(init_plugin_rchat_push)?;
                app.manage(Driver(handle));
                Ok(())
            })
            .build()
    }
}
#[cfg(any(target_os = "android", target_os = "ios"))]
pub use mobile::init;
