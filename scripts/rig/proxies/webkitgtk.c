// A WebKitGTK check for the proxy authentication signal used by the desktop.
// The companion test runs in a container with no external network.
#include <webkit2/webkit2.h>
#include <string.h>

static guint port;

static gboolean authenticate(WebKitWebView *view, WebKitAuthenticationRequest *request, gpointer data) {
    (void)view;
    (void)data;
    if (!webkit_authentication_request_is_for_proxy(request))
        return FALSE;
    if (g_strcmp0(webkit_authentication_request_get_host(request), "127.0.0.1") ||
        webkit_authentication_request_get_port(request) != port ||
        webkit_authentication_request_get_scheme(request) != WEBKIT_AUTHENTICATION_SCHEME_HTTP_BASIC ||
        webkit_authentication_request_is_retry(request)) {
        g_error("Unexpected proxy authentication challenge from %s:%u",
            webkit_authentication_request_get_host(request),
            webkit_authentication_request_get_port(request));
    }
    webkit_authentication_request_set_can_save_credentials(request, FALSE);
    WebKitCredential *credential = webkit_credential_new("rchat", "fixture", WEBKIT_CREDENTIAL_PERSISTENCE_NONE);
    webkit_authentication_request_authenticate(request, credential);
    webkit_credential_free(credential);
    return TRUE;
}

static gboolean finished(gpointer data) {
    (void)data;
    gtk_main_quit();
    return G_SOURCE_REMOVE;
}

int main(int argc, char **argv) {
    gtk_init(&argc, &argv);
    if (argc != 3) return 2;
    port = (guint)g_ascii_strtoull(argv[1], NULL, 10);
    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    WebKitWebView *view = WEBKIT_WEB_VIEW(webkit_web_view_new());
    gtk_container_add(GTK_CONTAINER(window), GTK_WIDGET(view));
    gtk_widget_show_all(window);
    const char *ignore[] = {"localhost", "127.0.0.1", "::1", NULL};
    char *uri = g_strdup_printf("http://127.0.0.1:%u", port);
    WebKitNetworkProxySettings *proxy = webkit_network_proxy_settings_new(uri, ignore);
    webkit_website_data_manager_set_network_proxy_settings(webkit_web_view_get_website_data_manager(view),
        WEBKIT_NETWORK_PROXY_MODE_CUSTOM, proxy);
    webkit_network_proxy_settings_free(proxy);
    g_free(uri);
    g_signal_connect(view, "authenticate", G_CALLBACK(authenticate), NULL);
    webkit_web_view_load_uri(view, argv[2]);
    g_timeout_add_seconds(8, finished, NULL);
    gtk_main();
    return 0;
}
