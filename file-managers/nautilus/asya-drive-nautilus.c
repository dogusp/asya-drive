/* SPDX-License-Identifier: GPL-3.0-or-later
 *
 * Asya Drive in GNOME Files: marks, the column "Availability" and the right-click menu.
 *
 * Everything here runs on Files' drawing thread, except for `read_all`, which asks our file system,
 * and `run_program`, which waits for asya-drive-cli. A file system that doesn't answer costs a
 * file two seconds of waiting without a mark, and the files after it nothing at all.
 */
#include "asya_drive_files.h"

#include <gio/gio.h>
#include <nautilus-extension.h>
#include <string.h>

#ifndef ASYA_DRIVE_CLI
#error "ASYA_DRIVE_CLI must be the path of asya-drive-cli"
#endif
#ifndef ASYA_DRIVE_MOUNTS
#define ASYA_DRIVE_MOUNTS "/proc/self/mountinfo"
#endif

#define COLUMN_ATTRIBUTE "asya_drive_availability"
/* How long Files waits for the mark of one file. */
#define ANSWER_WITHIN_MS 2000
/* Asking for all again: at the soonest after this, and never more than a tenth of the time. */
#define SOONEST_AGAIN_MS 1000
#define LATEST_AGAIN_MS 60000
#define REST_FACTOR 10
/* So many files are asked for in one go when all are; what Files asks for comes in between. */
#define CHUNK 256

#define ASYA_DRIVE_TYPE_EXTENSION (asya_drive_extension_get_type())
G_DECLARE_FINAL_TYPE(AsyaDriveExtension, asya_drive_extension, ASYA_DRIVE, EXTENSION, GObject)

/* A question for the reading thread. It and the drawing thread hold one reference each. The reading
 * thread touches `path`, `state` and `answered` alone, and those only until it hands it back. */
typedef struct {
    AsyaDriveExtension *extension;
    char *path;
    AdState state;
    /* The file is only compared when it is one of a refresh; it is held when Files waits for it. */
    NautilusFileInfo *file;
    bool refresh;
    GClosure *update_complete; /* NULL once answered, given up or cancelled */
    guint deadline;
    int answered; /* atomic: the reading thread is done with it */
} Question;

struct _AsyaDriveExtension {
    GObject parent_instance;
    AdFolders *folders;
    GHashTable *shown; /* NautilusFileInfo, not held → its path */
    GAsyncQueue *questions;
    bool reading; /* the thread is there */
    bool stuck;   /* it has not come back in time */
    GCancellable *cancellable;
    GDBusConnection *bus;
    guint signal;
    bool listening;
    guint again;
    GPtrArray *refreshing; /* the Questions still to be asked, or NULL */
    guint refresh_left;
    gint64 refresh_began;
    gint64 refresh_took;
    bool changed_meanwhile;
};

static void info_provider_init(NautilusInfoProviderInterface *interface);
static void menu_provider_init(NautilusMenuProviderInterface *interface);
static void column_provider_init(NautilusColumnProviderInterface *interface);

G_DEFINE_DYNAMIC_TYPE_EXTENDED(
    AsyaDriveExtension, asya_drive_extension, G_TYPE_OBJECT, 0,
    G_IMPLEMENT_INTERFACE_DYNAMIC(NAUTILUS_TYPE_INFO_PROVIDER, info_provider_init)
        G_IMPLEMENT_INTERFACE_DYNAMIC(NAUTILUS_TYPE_MENU_PROVIDER, menu_provider_init)
            G_IMPLEMENT_INTERFACE_DYNAMIC(NAUTILUS_TYPE_COLUMN_PROVIDER, column_provider_init))

static void refresh_soon(AsyaDriveExtension *self);
static void ask_chunk(AsyaDriveExtension *self);

/* --- What is known of a file ------------------------------------------------------------------ */

static GQuark state_quark(void)
{
    return g_quark_from_static_string("asya-drive-state");
}

/* On the file itself, so it goes when the file does. Nothing known yet is 0. */
static void remember_state(NautilusFileInfo *file, AdState state)
{
    guint value = ((guint)state.place << 8) | (guint)state.keep;
    g_object_set_qdata(G_OBJECT(file), state_quark(), GUINT_TO_POINTER(value));
}

static AdState known_state(NautilusFileInfo *file)
{
    guint value = GPOINTER_TO_UINT(g_object_get_qdata(G_OBJECT(file), state_quark()));
    return (AdState){(AdPlace)(value >> 8), (AdKeep)(value & 0xff)};
}

/* The file's path when it is one of ours; NULL for every other, without touching a disk. */
static char *our_path(AsyaDriveExtension *self, NautilusFileInfo *file)
{
    g_autoptr(GFile) location = nautilus_file_info_get_location(file);
    if (location == NULL || !g_file_is_native(location)) {
        return NULL;
    }
    char *path = g_file_get_path(location);
    if (path != NULL && !ad_folders_inside(self->folders, path)) {
        g_clear_pointer(&path, g_free);
    }
    return path;
}

static void file_gone(gpointer extension, GObject *file)
{
    g_hash_table_remove(ASYA_DRIVE_EXTENSION(extension)->shown, file);
}

static void remember_shown(AsyaDriveExtension *self, NautilusFileInfo *file, const char *path)
{
    if (!g_hash_table_contains(self->shown, file)) {
        g_object_weak_ref(G_OBJECT(file), file_gone, self);
    }
    g_hash_table_insert(self->shown, file, g_strdup(path));
}

/* --- The reading thread ----------------------------------------------------------------------- */

static void question_clear(gpointer data)
{
    Question *question = data;
    g_free(question->path);
}

static void question_unref(gpointer question)
{
    g_atomic_rc_box_release_full(question, question_clear);
}

static gboolean question_back(gpointer data);

static gpointer read_all(gpointer data)
{
    g_autoptr(GAsyncQueue) questions = data;
    for (;;) {
        Question *question = g_async_queue_pop(questions);
        if (question->path == NULL) { /* the end */
            question_unref(question);
            return NULL;
        }
        question->state = ad_state_read(question->path);
        g_atomic_int_set(&question->answered, 1);
        /* Always through the main loop: g_main_context_invoke may run it right here. As urgent as the
         * deadline, so that a busy Files isn't taken for a file system that doesn't answer. */
        g_idle_add_full(G_PRIORITY_DEFAULT, question_back, question, question_unref);
    }
}

static bool start_reading(AsyaDriveExtension *self)
{
    if (!self->reading) {
        GThread *thread = g_thread_try_new("asya-drive", read_all,
                                           g_async_queue_ref(self->questions), NULL);
        if (thread == NULL) {
            g_async_queue_unref(self->questions);
            return false;
        }
        /* Never joined: it may be waiting for a file system that doesn't answer. */
        g_thread_unref(thread);
        self->reading = true;
    }
    return true;
}

static Question *question_new(AsyaDriveExtension *self, NautilusFileInfo *file, const char *path)
{
    Question *question = g_atomic_rc_box_new0(Question);
    question->extension = self;
    question->file = file;
    question->path = g_strdup(path);
    return question;
}

/* Ends what Files waits for. The closure is its own to call or not. */
static GClosure *question_close(Question *question)
{
    if (question->deadline != 0) {
        g_source_remove(question->deadline);
        question->deadline = 0;
    }
    return g_steal_pointer(&question->update_complete);
}

static void answer(Question *question)
{
    GClosure *update_complete = question_close(question);
    if (update_complete == NULL) {
        return;
    }
    NautilusFileInfo *file = g_steal_pointer(&question->file);
    AsyaDriveExtension *self = g_object_ref(question->extension);
    nautilus_info_provider_update_complete_invoke(
        update_complete, NAUTILUS_INFO_PROVIDER(self), (NautilusOperationHandle *)question,
        NAUTILUS_OPERATION_COMPLETE);
    g_closure_unref(update_complete);
    g_object_unref(file);
    g_object_unref(self);
    question_unref(question); /* the drawing thread's */
}

static void show_state(NautilusFileInfo *file, AdState state)
{
    remember_state(file, state);
    const char *icon = ad_mark_icon(ad_state_mark(state));
    if (icon != NULL) {
        /* Files puts "emblem-" before the name. The symbolic one, as its own are. */
        g_autofree char *emblem = g_strconcat(icon + strlen("emblem-"), "-symbolic", NULL);
        nautilus_file_info_add_emblem(file, emblem);
    }
    const char *text = ad_state_text(state);
    if (text != NULL) {
        nautilus_file_info_add_string_attribute(file, COLUMN_ATTRIBUTE, text);
    }
}

static void refresh_answered(AsyaDriveExtension *self, Question *question)
{
    /* The file may be gone, and another one at its place in memory: the path tells. */
    const char *path = g_hash_table_lookup(self->shown, question->file);
    if (path != NULL && strcmp(path, question->path) == 0) {
        AdState known = known_state(question->file);
        if (known.place != question->state.place || known.keep != question->state.keep) {
            /* Files then asks for this one anew. */
            nautilus_file_info_invalidate_extension_info(question->file);
        }
    }
    if (--self->refresh_left > 0) {
        return;
    }
    if (self->refreshing != NULL && self->refreshing->len > 0) {
        ask_chunk(self);
        return;
    }
    g_clear_pointer(&self->refreshing, g_ptr_array_unref);
    self->refresh_took = (g_get_monotonic_time() - self->refresh_began) / 1000;
    if (self->changed_meanwhile) {
        self->changed_meanwhile = false;
        refresh_soon(self);
    }
}

/* The reading thread is done with a question. */
static gboolean question_back(gpointer data)
{
    Question *question = data;
    AsyaDriveExtension *self = question->extension;
    if (self == NULL) {
        return G_SOURCE_REMOVE;
    }
    if (self->stuck) {
        self->stuck = false;
        refresh_soon(self);
    }
    if (question->refresh) {
        refresh_answered(self, question);
    } else if (question->update_complete != NULL) {
        show_state(question->file, question->state);
        answer(question);
    }
    g_object_unref(self); /* the question's, taken when it was asked */
    return G_SOURCE_REMOVE;
}

static void ask(AsyaDriveExtension *self, Question *question)
{
    g_object_ref(self);
    g_async_queue_push(self->questions, question);
}

/* --- Marks and the column --------------------------------------------------------------------- */

static void something_changed(GDBusConnection *bus, const char *sender, const char *path,
                              const char *interface, const char *signal, GVariant *parameters,
                              gpointer extension)
{
    refresh_soon(ASYA_DRIVE_EXTENSION(extension));
}

static void bus_there(GObject *source, GAsyncResult *result, gpointer extension)
{
    g_autoptr(AsyaDriveExtension) self = extension;
    /* Without a session bus the marks are those of when the folder was opened. */
    self->bus = g_bus_get_finish(result, NULL);
    if (self->bus == NULL || g_cancellable_is_cancelled(self->cancellable)) {
        return;
    }
    /* From anybody: all it does is that the marks are read again, at most once a second. */
    self->signal = g_dbus_connection_signal_subscribe(
        self->bus, NULL, AD_BUS_INTERFACE, AD_BUS_SIGNAL, AD_BUS_PATH, NULL,
        G_DBUS_SIGNAL_FLAGS_NONE, something_changed, self, NULL);
}

static void start_listening(AsyaDriveExtension *self)
{
    if (!self->listening) {
        self->listening = true;
        g_bus_get(G_BUS_TYPE_SESSION, self->cancellable, bus_there, g_object_ref(self));
    }
}

static gboolean too_late(gpointer data)
{
    Question *question = data;
    question->deadline = 0;
    if (g_atomic_int_get(&question->answered)) {
        /* It was Files that was slow. The answer is on its way through the main loop. */
        return G_SOURCE_REMOVE;
    }
    question->extension->stuck = true;
    answer(question);
    return G_SOURCE_REMOVE;
}

static NautilusOperationResult update_file_info(NautilusInfoProvider *provider,
                                                NautilusFileInfo *file, GClosure *update_complete,
                                                NautilusOperationHandle **handle)
{
    AsyaDriveExtension *self = ASYA_DRIVE_EXTENSION(provider);
    /* Files has dropped its mark before it asks, so nothing is shown of it now. Were the old state
     * kept, a refresh would find nothing changed when no answer comes, and the mark stay away. */
    remember_state(file, (AdState){AD_PLACE_UNKNOWN, AD_KEEP_UNKNOWN});
    ad_folders_refresh(self->folders);
    g_autofree char *path = our_path(self, file);
    if (path == NULL) {
        return NAUTILUS_OPERATION_COMPLETE;
    }
    start_listening(self);
    remember_shown(self, file, path);
    if (self->stuck || !start_reading(self)) {
        return NAUTILUS_OPERATION_COMPLETE;
    }
    Question *question = question_new(self, g_object_ref(file), path);
    question->update_complete = g_closure_ref(update_complete);
    question->deadline = g_timeout_add(ANSWER_WITHIN_MS, too_late, question);
    *handle = (NautilusOperationHandle *)question;
    ask(self, g_atomic_rc_box_acquire(question));
    return NAUTILUS_OPERATION_IN_PROGRESS;
}

static void cancel_update(NautilusInfoProvider *provider, NautilusOperationHandle *handle)
{
    Question *question = (Question *)handle;
    GClosure *update_complete = question_close(question);
    if (update_complete != NULL) {
        g_closure_unref(update_complete);
        g_clear_object(&question->file);
        question_unref(question);
    }
}

static void info_provider_init(NautilusInfoProviderInterface *interface)
{
    interface->update_file_info = update_file_info;
    interface->cancel_update = cancel_update;
}

static GList *get_columns(NautilusColumnProvider *provider)
{
    return g_list_prepend(NULL, nautilus_column_new("AsyaDrive::availability", COLUMN_ATTRIBUTE,
                                                    "Availability",
                                                    "Whether the file is on this computer"));
}

static void column_provider_init(NautilusColumnProviderInterface *interface)
{
    interface->get_columns = get_columns;
}

/* Asks for all files again that Files has in memory, a chunk at a time. */
static gboolean refresh_now(gpointer extension)
{
    AsyaDriveExtension *self = ASYA_DRIVE_EXTENSION(extension);
    self->again = 0;
    if (self->stuck || g_hash_table_size(self->shown) == 0 || !start_reading(self)) {
        return G_SOURCE_REMOVE;
    }
    self->refreshing = g_ptr_array_new_with_free_func(question_unref);
    self->refresh_began = g_get_monotonic_time();
    GHashTableIter files;
    gpointer file, path;
    g_hash_table_iter_init(&files, self->shown);
    while (g_hash_table_iter_next(&files, &file, &path)) {
        Question *question = question_new(self, file, path);
        question->refresh = true;
        g_ptr_array_add(self->refreshing, question);
    }
    ask_chunk(self);
    return G_SOURCE_REMOVE;
}

static void ask_chunk(AsyaDriveExtension *self)
{
    while (self->refreshing->len > 0 && self->refresh_left < CHUNK) {
        Question *question = g_ptr_array_steal_index(self->refreshing, self->refreshing->len - 1);
        self->refresh_left++;
        ask(self, question);
    }
}

static void refresh_soon(AsyaDriveExtension *self)
{
    if (self->refreshing != NULL) {
        self->changed_meanwhile = true;
    } else if (self->again == 0 && g_hash_table_size(self->shown) > 0) {
        gint64 rest = CLAMP(self->refresh_took * REST_FACTOR, SOONEST_AGAIN_MS, LATEST_AGAIN_MS);
        self->again = g_timeout_add((guint)rest, refresh_now, self);
    }
}

/* --- The menu --------------------------------------------------------------------------------- */

typedef struct {
    GPtrArray *paths;
    AdAction action;
} Work;

static void work_free(gpointer data, GClosure *closure)
{
    Work *work = data;
    g_ptr_array_unref(work->paths);
    g_free(work);
}

static Work *work_new(GPtrArray *paths, AdAction action)
{
    Work *work = g_new(Work, 1);
    work->paths = g_ptr_array_ref(paths);
    work->action = action;
    return work;
}

static gpointer run_program(gpointer data)
{
    Work *work = data;
    int status = ad_run(ASYA_DRIVE_CLI, work->action, (const char *const *)work->paths->pdata,
                        work->paths->len);
    if (ad_run_untold(status)) {
        /* No names: the log is read by others. */
        g_warning("%s could not do or tell a choice in the menu (status %d)", ASYA_DRIVE_CLI,
                  status);
    }
    work_free(work, NULL);
    return NULL;
}

static void chosen(NautilusMenuItem *item, gpointer data)
{
    const Work *work = data;
    Work *own = work_new(work->paths, work->action);
    GThread *thread = g_thread_try_new("asya-drive-cli", run_program, own, NULL);
    if (thread == NULL) {
        g_warning("%s could not be run for a choice in the menu: no thread", ASYA_DRIVE_CLI);
        work_free(own, NULL);
    } else {
        g_thread_unref(thread);
    }
}

static GList *add_item(GList *items, const char *name, AdAction action, GPtrArray *paths)
{
    NautilusMenuItem *item = nautilus_menu_item_new(name, ad_action_text(action), NULL, NULL);
    g_signal_connect_data(item, "activate", G_CALLBACK(chosen), work_new(paths, action), work_free,
                          G_CONNECT_DEFAULT);
    return g_list_append(items, item);
}

static GList *get_file_items(NautilusMenuProvider *provider, GList *files)
{
    AsyaDriveExtension *self = ASYA_DRIVE_EXTENSION(provider);
    if (files == NULL) {
        return NULL;
    }
    ad_folders_refresh(self->folders);
    g_autoptr(GPtrArray) paths = g_ptr_array_new_with_free_func(g_free);
    g_autoptr(GArray) states = g_array_new(FALSE, FALSE, sizeof(AdState));
    for (GList *file = files; file != NULL; file = file->next) {
        /* One that isn't ours, and there is no menu: half of what is selected would be a riddle. */
        char *path = our_path(self, file->data);
        if (path == NULL) {
            return NULL;
        }
        g_ptr_array_add(paths, path);
        AdState state = known_state(file->data);
        g_array_append_val(states, state);
    }
    AdMenu menu = ad_menu_for((const AdState *)(const void *)states->data, states->len);
    if (!ad_program_here(ASYA_DRIVE_CLI)) {
        return NULL;
    }
    GList *items = NULL;
    if (menu.download) {
        items = add_item(items, "AsyaDrive::download", AD_ACTION_DOWNLOAD, paths);
    }
    if (menu.keep) {
        items = add_item(items, "AsyaDrive::keep", AD_ACTION_KEEP, paths);
    }
    if (menu.stop_keeping) {
        items = add_item(items, "AsyaDrive::stop-keeping", AD_ACTION_STOP_KEEPING, paths);
    }
    if (menu.kept_by_folder) {
        NautilusMenuItem *line = nautilus_menu_item_new("AsyaDrive::kept-by-folder",
                                                        AD_KEPT_BY_FOLDER_TEXT, NULL, NULL);
        g_object_set(line, "sensitive", FALSE, NULL);
        items = g_list_append(items, line);
    }
    if (menu.free_up) {
        items = add_item(items, "AsyaDrive::free-up", AD_ACTION_FREE_UP, paths);
    }
    return items;
}

static void menu_provider_init(NautilusMenuProviderInterface *interface)
{
    interface->get_file_items = get_file_items;
}

/* --- The object and the module ---------------------------------------------------------------- */

static void asya_drive_extension_init(AsyaDriveExtension *self)
{
    self->folders = ad_folders_new(ASYA_DRIVE_MOUNTS);
    self->shown = g_hash_table_new_full(NULL, NULL, NULL, g_free);
    self->questions = g_async_queue_new_full(question_unref);
    self->cancellable = g_cancellable_new();
}

static void asya_drive_extension_dispose(GObject *object)
{
    AsyaDriveExtension *self = ASYA_DRIVE_EXTENSION(object);
    g_cancellable_cancel(self->cancellable);
    if (self->signal != 0) {
        g_dbus_connection_signal_unsubscribe(self->bus, self->signal);
        self->signal = 0;
    }
    g_clear_object(&self->bus);
    g_clear_handle_id(&self->again, g_source_remove);
    GHashTableIter files;
    gpointer file;
    g_hash_table_iter_init(&files, self->shown);
    while (g_hash_table_iter_next(&files, &file, NULL)) {
        g_object_weak_unref(G_OBJECT(file), file_gone, self);
        g_hash_table_iter_remove(&files);
    }
    if (self->reading) {
        self->reading = false;
        g_async_queue_push(self->questions, g_atomic_rc_box_new0(Question));
    }
    G_OBJECT_CLASS(asya_drive_extension_parent_class)->dispose(object);
}

static void asya_drive_extension_finalize(GObject *object)
{
    AsyaDriveExtension *self = ASYA_DRIVE_EXTENSION(object);
    ad_folders_free(self->folders);
    g_clear_object(&self->bus);
    g_clear_pointer(&self->shown, g_hash_table_unref);
    g_clear_pointer(&self->refreshing, g_ptr_array_unref);
    g_clear_pointer(&self->questions, g_async_queue_unref);
    g_clear_object(&self->cancellable);
    G_OBJECT_CLASS(asya_drive_extension_parent_class)->finalize(object);
}

static void asya_drive_extension_class_init(AsyaDriveExtensionClass *class)
{
    G_OBJECT_CLASS(class)->dispose = asya_drive_extension_dispose;
    G_OBJECT_CLASS(class)->finalize = asya_drive_extension_finalize;
}

static void asya_drive_extension_class_finalize(AsyaDriveExtensionClass *class)
{
}

G_MODULE_EXPORT void nautilus_module_initialize(GTypeModule *module)
{
    asya_drive_extension_register_type(module);
}

G_MODULE_EXPORT void nautilus_module_shutdown(void)
{
}

G_MODULE_EXPORT void nautilus_module_list_types(const GType **types, int *count)
{
    static GType all[1];
    all[0] = ASYA_DRIVE_TYPE_EXTENSION;
    *types = all;
    *count = 1;
}
