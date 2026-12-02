#include <gtk/gtk.h>

int datastratum_pairing(const char *code) {
    if (!gtk_init_check(NULL,NULL)) return 1;
    GtkWidget *dialog = gtk_message_dialog_new(NULL, GTK_DIALOG_MODAL, GTK_MESSAGE_INFO,
        GTK_BUTTONS_CLOSE, "%s", "Enter this code in DataStratum");
    gtk_window_set_title(GTK_WINDOW(dialog), "DataStratum pairing");
    gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dialog), "%s\n\nExpires in 90 seconds.", code);
    gtk_dialog_run(GTK_DIALOG(dialog));
    gtk_widget_destroy(dialog);
    return 0;
}
