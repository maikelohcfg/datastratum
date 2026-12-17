#include <gtk/gtk.h>

int datastratum_pairing(const char *code) {
    if (!gtk_init_check(NULL,NULL)) return 1;
    GtkWidget *dialog = gtk_message_dialog_new(NULL, 0, GTK_MESSAGE_INFO,
        GTK_BUTTONS_CLOSE, "%s", "Enter this code in DataStratum");
    gtk_window_set_title(GTK_WINDOW(dialog), "DataStratum pairing");
    // Stay visible without taking keyboard focus from the operator's app.
    gtk_window_set_keep_above(GTK_WINDOW(dialog), TRUE);
    gtk_window_set_focus_on_map(GTK_WINDOW(dialog), FALSE);
    gtk_window_set_accept_focus(GTK_WINDOW(dialog), FALSE);
    gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dialog), "%s\n\nExpires in 90 seconds.", code);
    gtk_dialog_run(GTK_DIALOG(dialog));
    gtk_widget_destroy(dialog);
    return 0;
}
