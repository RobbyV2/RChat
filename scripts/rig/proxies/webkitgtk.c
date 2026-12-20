// Check the authenticated SOCKS5 settings used by the Linux desktop.
#include <webkit2/webkit2.h>

static gboolean finished(gpointer data) {
    (void)data;
    gtk_main_quit();
    return G_SOURCE_REMOVE;
}

int main(int argc, char **argv) {
    gtk_init(&argc, &argv);
    if (argc != 3) return 2;
    guint port = (guint)g_ascii_strtoull(argv[1], NULL, 10);
    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    WebKitWebView *view = WEBKIT_WEB_VIEW(webkit_web_view_new());
    gtk_container_add(GTK_CONTAINER(window), GTK_WIDGET(view));
    gtk_widget_show_all(window);
    const char *ignore[] = {"localhost", "127.0.0.1", "::1", NULL};
    char *uri = g_strdup_printf("socks5://rchat:fixture@127.0.0.1:%u", port);
    WebKitNetworkProxySettings *proxy = webkit_network_proxy_settings_new(uri, ignore);
    webkit_website_data_manager_set_network_proxy_settings(webkit_web_view_get_website_data_manager(view),
        WEBKIT_NETWORK_PROXY_MODE_CUSTOM, proxy);
    webkit_network_proxy_settings_free(proxy);
    g_free(uri);
    webkit_web_view_load_uri(view, argv[2]);
    g_timeout_add_seconds(8, finished, NULL);
    gtk_main();
    return 0;
}
