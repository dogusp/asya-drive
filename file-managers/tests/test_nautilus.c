/* SPDX-License-Identifier: GPL-3.0-or-later
 *
 * The add-on for GNOME Files without Files: its interfaces are called as Files calls them, on files
 * of the test's own whose attribute stands on the disk. A bus of the test's own carries the signal.
 */
#include "asya_drive_files.h"

#include <gio/gio.h>
#include <glib/gstdio.h>
#include <nautilus-extension.h>
#include <string.h>
#include <sys/xattr.h>
#include <unistd.h>

/* The add-on's questions go to test_state_read below (the build gives it that name). */
#undef ad_state_read
AdState ad_state_read(const char *path);

void nautilus_module_initialize(GTypeModule *module);
void nautilus_module_shutdown(void);
void nautilus_module_list_types(const GType **types, int *count);

#define DRIVE TEST_WORK "/drive"

/* --- A file system that can be held up ---------------------------------------------------------- */

static GMutex gate;
static GCond gate_opened;
static bool gate_closed;
static int waiting; /* atomic */

AdState test_state_read(const char *path)
{
    g_mutex_lock(&gate);
    while (gate_closed) {
        g_atomic_int_set(&waiting, 1);
        g_cond_wait(&gate_opened, &gate);
    }
    g_atomic_int_set(&waiting, 0);
    g_mutex_unlock(&gate);
    return ad_state_read(path);
}

static void set_gate(bool closed)
{
    g_mutex_lock(&gate);
    gate_closed = closed;
    g_cond_broadcast(&gate_opened);
    g_mutex_unlock(&gate);
}

/* --- A file as Files has it ------------------------------------------------------------------- */

#define FAKE_TYPE_FILE (fake_file_get_type())
G_DECLARE_FINAL_TYPE(FakeFile, fake_file, FAKE, FILE, GObject)

struct _FakeFile {
    GObject parent_instance;
    GFile *location;
    GPtrArray *emblems;
    char *availability;
    int invalidated;
};

static GFile *fake_get_location(NautilusFileInfo *info)
{
    return g_object_ref(FAKE_FILE(info)->location);
}

static void fake_add_emblem(NautilusFileInfo *info, const char *name)
{
    g_ptr_array_add(FAKE_FILE(info)->emblems, g_strdup(name));
}

static void fake_add_string_attribute(NautilusFileInfo *info, const char *name, const char *value)
{
    g_assert_cmpstr(name, ==, "asya_drive_availability");
    g_set_str(&FAKE_FILE(info)->availability, value);
}

static void fake_invalidate(NautilusFileInfo *info)
{
    FAKE_FILE(info)->invalidated++;
}

static void fake_file_info_init(NautilusFileInfoInterface *interface)
{
    interface->get_location = fake_get_location;
    interface->add_emblem = fake_add_emblem;
    interface->add_string_attribute = fake_add_string_attribute;
    interface->invalidate_extension_info = fake_invalidate;
}

G_DEFINE_FINAL_TYPE_WITH_CODE(FakeFile, fake_file, G_TYPE_OBJECT,
                              G_IMPLEMENT_INTERFACE(NAUTILUS_TYPE_FILE_INFO, fake_file_info_init))

static void fake_file_init(FakeFile *file)
{
    file->emblems = g_ptr_array_new_with_free_func(g_free);
}

static void fake_file_finalize(GObject *object)
{
    FakeFile *file = FAKE_FILE(object);
    g_object_unref(file->location);
    g_ptr_array_unref(file->emblems);
    g_free(file->availability);
    G_OBJECT_CLASS(fake_file_parent_class)->finalize(object);
}

static void fake_file_class_init(FakeFileClass *class)
{
    G_OBJECT_CLASS(class)->finalize = fake_file_finalize;
}

static FakeFile *fake_file(GFile *location)
{
    FakeFile *file = g_object_new(FAKE_TYPE_FILE, NULL);
    file->location = location;
    return file;
}

/* A file on the disk with that attribute; without one when `state` is NULL. */
static FakeFile *file_with(const char *name, const char *state)
{
    g_autofree char *path = g_build_filename(DRIVE, name, NULL);
    g_autoptr(GError) error = NULL;
    g_file_set_contents(path, "", 0, &error);
    g_assert_no_error(error);
    if (state != NULL) {
        g_assert_no_errno(setxattr(path, AD_ATTRIBUTE, state, strlen(state), 0));
    }
    return fake_file(g_file_new_for_path(path));
}

/* --- Files -------------------------------------------------------------------------------------- */

static GObject *extension;
static int completed;

static void update_complete(NautilusInfoProvider *provider, NautilusOperationHandle *handle,
                            NautilusOperationResult result, gpointer data)
{
    g_assert_cmpint(result, ==, NAUTILUS_OPERATION_COMPLETE);
    g_assert_nonnull(handle);
    completed++;
}

static NautilusOperationResult ask_of(GObject *provider, FakeFile *file, NautilusOperationHandle **handle)
{
    GClosure *closure = g_cclosure_new(G_CALLBACK(update_complete), NULL, NULL);
    g_closure_set_marshal(closure, g_cclosure_marshal_generic);
    NautilusOperationResult result = nautilus_info_provider_update_file_info(
        NAUTILUS_INFO_PROVIDER(provider), NAUTILUS_FILE_INFO(file), closure, handle);
    g_closure_unref(closure);
    return result;
}

static NautilusOperationResult ask_for(FakeFile *file, NautilusOperationHandle **handle)
{
    /* As Files: what it had of the file is gone before it asks. */
    g_ptr_array_set_size(file->emblems, 0);
    g_clear_pointer(&file->availability, g_free);
    return ask_of(extension, file, handle);
}

static gboolean give_up(gpointer data)
{
    g_error("nothing came within 20 seconds");
    return G_SOURCE_REMOVE;
}

#define WAIT_UNTIL(condition)                                                                      \
    do {                                                                                           \
        guint limit = g_timeout_add_seconds(20, give_up, NULL);                                    \
        while (!(condition)) {                                                                     \
            g_main_context_iteration(NULL, TRUE);                                                  \
        }                                                                                          \
        g_source_remove(limit);                                                                    \
    } while (0)

static void set_true(gpointer flag)
{
    *(gboolean *)flag = TRUE;
}

static void wait_a_moment(guint milliseconds)
{
    gboolean over = FALSE;
    g_timeout_add_once(milliseconds, set_true, &over);
    while (!over) {
        g_main_context_iteration(NULL, TRUE);
    }
}

static void get_mark(FakeFile *file)
{
    NautilusOperationHandle *handle = NULL;
    int before = completed;
    g_assert_cmpint(ask_for(file, &handle), ==, NAUTILUS_OPERATION_IN_PROGRESS);
    g_assert_cmpint(completed, ==, before); /* never before it has returned */
    WAIT_UNTIL(completed == before + 1);
}

static void assert_mark(const char *name, const char *state, const char *emblem, const char *text)
{
    g_autoptr(FakeFile) file = file_with(name, state);
    get_mark(file);
    if (emblem == NULL) {
        g_assert_cmpuint(file->emblems->len, ==, 0);
    } else {
        g_assert_cmpuint(file->emblems->len, ==, 1);
        g_assert_cmpstr(file->emblems->pdata[0], ==, emblem);
    }
    g_assert_cmpstr(file->availability, ==, text);
}

static void test_marks(void)
{
    assert_mark("online", "online no", "asya-drive-online-symbolic", "Online only");
    assert_mark("here", "here no", "asya-drive-here-symbolic", "On this computer");
    assert_mark("kept", "here kept", "asya-drive-kept-symbolic", "Always kept");
    assert_mark("coming", "downloading kept", "asya-drive-downloading-symbolic", "Downloading");
    assert_mark("partly", "partly no", NULL, "Partly on this computer");
    assert_mark("own", "not-synced no", NULL, "Doesn't sync");
    assert_mark("nothing", NULL, NULL, NULL);
    assert_mark("two\nlines \xff", "online no", "asya-drive-online-symbolic", "Online only");
}

static void test_files_of_others(void)
{
    NautilusOperationHandle *handle = NULL;
    g_autoptr(FakeFile) beside = fake_file(g_file_new_for_path(TEST_WORK "/drive2/a"));
    g_autoptr(FakeFile) itself = fake_file(g_file_new_for_path(DRIVE));
    g_autoptr(FakeFile) remote = fake_file(g_file_new_for_uri("sftp://host/drive/a"));
    g_assert_cmpint(ask_for(beside, &handle), ==, NAUTILUS_OPERATION_COMPLETE);
    g_assert_cmpint(ask_for(itself, &handle), ==, NAUTILUS_OPERATION_COMPLETE);
    g_assert_cmpint(ask_for(remote, &handle), ==, NAUTILUS_OPERATION_COMPLETE);
    g_assert_null(handle);
}

static void test_cancel(void)
{
    g_autoptr(FakeFile) file = file_with("cancelled", "online no");
    NautilusOperationHandle *handle = NULL;
    int before = completed;
    g_assert_cmpint(ask_for(file, &handle), ==, NAUTILUS_OPERATION_IN_PROGRESS);
    nautilus_info_provider_cancel_update(NAUTILUS_INFO_PROVIDER(extension), handle);
    /* The one after it is answered, so the cancelled one has been through. */
    assert_mark("after", "here no", "asya-drive-here-symbolic", "On this computer");
    g_assert_cmpint(completed, ==, before + 1);
    g_assert_cmpuint(file->emblems->len, ==, 0);
}

static void test_many(void)
{
    enum { MANY = 2000 };
    g_autoptr(GPtrArray) files = g_ptr_array_new_with_free_func(g_object_unref);
    int before = completed;
    for (int i = 0; i < MANY; i++) {
        g_autofree char *name = g_strdup_printf("many-%d", i);
        g_ptr_array_add(files, file_with(name, "online no"));
    }
    for (int i = 0; i < MANY; i++) {
        NautilusOperationHandle *handle = NULL;
        g_assert_cmpint(ask_for(files->pdata[i], &handle), ==, NAUTILUS_OPERATION_IN_PROGRESS);
    }
    WAIT_UNTIL(completed == before + MANY);
    for (int i = 0; i < MANY; i++) {
        g_assert_cmpuint(FAKE_FILE(files->pdata[i])->emblems->len, ==, 1);
    }
}

/* The file system stops answering, Files asks again, and it comes back: the mark does too. */
static void test_held_up(void)
{
    g_autoptr(FakeFile) file = file_with("held-up", "online no");
    g_autoptr(FakeFile) next = file_with("held-up-next", "online no");
    NautilusOperationHandle *handle = NULL;
    get_mark(file);
    set_gate(true);
    int before = completed;
    g_assert_cmpint(ask_for(file, &handle), ==, NAUTILUS_OPERATION_IN_PROGRESS);
    /* After its two seconds Files goes on without a mark. */
    WAIT_UNTIL(completed == before + 1);
    g_assert_cmpuint(file->emblems->len, ==, 0);
    /* The next one isn't even waited for. */
    g_assert_cmpint(ask_for(next, &handle), ==, NAUTILUS_OPERATION_COMPLETE);
    g_assert_cmpint(ask_for(file, &handle), ==, NAUTILUS_OPERATION_COMPLETE);
    g_assert_cmpint(file->invalidated, ==, 0);
    set_gate(false);
    WAIT_UNTIL(file->invalidated > 0 && next->invalidated > 0);
    get_mark(file);
    get_mark(next);
    g_assert_cmpstr(file->availability, ==, "Online only");
    g_assert_cmpstr(next->availability, ==, "Online only");
}

/* Files itself is busy for longer than it waits, and the answer is there all the time. */
static void test_busy_files(void)
{
    g_autoptr(FakeFile) file = file_with("busy", "online no");
    g_autoptr(FakeFile) next = file_with("busy-next", "online no");
    NautilusOperationHandle *handle = NULL;
    int before = completed;
    g_assert_cmpint(ask_for(file, &handle), ==, NAUTILUS_OPERATION_IN_PROGRESS);
    g_usleep(2500 * 1000);
    WAIT_UNTIL(completed == before + 1);
    g_assert_cmpstr(file->availability, ==, "Online only");
    g_assert_cmpint(ask_for(next, &handle), ==, NAUTILUS_OPERATION_IN_PROGRESS);
    WAIT_UNTIL(completed == before + 2);
}

/* Files lets go of the add-on while questions are open. */
static void test_end_while_asking(void)
{
    enum { OPEN = 20 };
    g_autoptr(GPtrArray) files = g_ptr_array_new_with_free_func(g_object_unref);
    GObject *other = g_object_new(G_OBJECT_TYPE(extension), NULL);
    g_object_add_weak_pointer(other, (gpointer *)&other);
    int before = completed;
    set_gate(true);
    for (int i = 0; i < OPEN; i++) {
        g_autofree char *name = g_strdup_printf("end-%d", i);
        NautilusOperationHandle *handle = NULL;
        g_ptr_array_add(files, file_with(name, "online no"));
        g_assert_cmpint(ask_of(other, files->pdata[i], &handle), ==,
                        NAUTILUS_OPERATION_IN_PROGRESS);
        if (i % 2 == 1) {
            nautilus_info_provider_cancel_update(NAUTILUS_INFO_PROVIDER(other), handle);
        }
    }
    for (int i = 0; i < 400 && !g_atomic_int_get(&waiting); i++) {
        g_usleep(50000);
    }
    g_assert_true(g_atomic_int_get(&waiting));
    g_object_unref(other);
    set_gate(false);
    /* The questions hold it until they are through; then it is gone, and nothing leads to it. */
    WAIT_UNTIL(other == NULL);
    g_assert_cmpint(completed, ==, before + OPEN / 2);
    g_ptr_array_set_size(files, 0);
    assert_mark("after-the-end", "here no", "asya-drive-here-symbolic", "On this computer");
}

static void test_signal(void)
{
    g_autoptr(FakeFile) changed = file_with("changed", "online no");
    g_autoptr(FakeFile) same = file_with("same", "online no");
    FakeFile *gone = file_with("gone", "online no");
    get_mark(changed);
    get_mark(same);
    get_mark(gone);
    g_object_unref(gone);
    g_assert_no_errno(setxattr(DRIVE "/changed", AD_ATTRIBUTE, "here no", 7, 0));

    g_autoptr(GError) error = NULL;
    g_autoptr(GDBusConnection) bus = g_bus_get_sync(G_BUS_TYPE_SESSION, NULL, &error);
    g_assert_no_error(error);
    /* Again until it is heard: when the add-on has come to listen isn't told to anybody. */
    for (int i = 0; i < 20 && changed->invalidated == 0; i++) {
        g_dbus_connection_emit_signal(bus, NULL, AD_BUS_PATH, AD_BUS_INTERFACE, AD_BUS_SIGNAL,
                                      g_variant_new("(s)", "account"), &error);
        g_assert_no_error(error);
        wait_a_moment(500);
    }
    g_assert_cmpint(changed->invalidated, >=, 1);
    g_assert_cmpint(same->invalidated, ==, 0);
    /* As Files does when it is told so. */
    get_mark(changed);
    g_assert_cmpstr(changed->availability, ==, "On this computer");
}

/* --- The menu --------------------------------------------------------------------------------- */

static GList *menu_of(FakeFile *first, FakeFile *second)
{
    g_autoptr(GList) files = g_list_append(NULL, first);
    if (second != NULL) {
        files = g_list_append(files, second);
    }
    return nautilus_menu_provider_get_file_items(NAUTILUS_MENU_PROVIDER(extension), files);
}

static void assert_menu(GList *items, const char *wanted)
{
    g_autoptr(GString) labels = g_string_new(NULL);
    for (GList *item = items; item != NULL; item = item->next) {
        g_autofree char *label = NULL;
        gboolean sensitive = FALSE;
        g_object_get(item->data, "label", &label, "sensitive", &sensitive, NULL);
        g_string_append_printf(labels, "%s%s|", label, sensitive ? "" : " (off)");
    }
    g_assert_cmpstr(labels->str, ==, wanted);
    /* An empty list is no list to that function. */
    if (items != NULL) {
        nautilus_menu_item_list_free(items);
    }
}

static void test_menu(void)
{
    g_autoptr(FakeFile) online = file_with("m-online", "online no");
    g_autoptr(FakeFile) here = file_with("m-here", "here no");
    g_autoptr(FakeFile) kept = file_with("m-kept", "here kept");
    g_autoptr(FakeFile) within = file_with("m-within", "here kept-by-folder");
    g_autoptr(FakeFile) unasked = file_with("m-unasked", "here no");
    g_autoptr(FakeFile) other = fake_file(g_file_new_for_path(TEST_WORK "/other"));
    get_mark(online);
    get_mark(here);
    get_mark(kept);
    get_mark(within);
    assert_menu(menu_of(online, NULL), "Download now|Always keep on this device|");
    assert_menu(menu_of(here, NULL), "Always keep on this device|Free up space|");
    assert_menu(menu_of(kept, NULL), "Stop always keeping on this device|");
    assert_menu(menu_of(within, NULL), "Always kept with its folder (off)|");
    assert_menu(menu_of(unasked, NULL), "Download now|Always keep on this device|Free up space|");
    assert_menu(menu_of(online, here), "Download now|Always keep on this device|Free up space|");
    assert_menu(menu_of(other, NULL), "");
    assert_menu(menu_of(online, other), "");
    g_assert_null(nautilus_menu_provider_get_file_items(NAUTILUS_MENU_PROVIDER(extension), NULL));
    g_assert_null(nautilus_menu_provider_get_background_items(NAUTILUS_MENU_PROVIDER(extension),
                                                             NAUTILUS_FILE_INFO(online)));
}

static void test_choosing(void)
{
    g_autoptr(FakeFile) first = file_with("--stop\n\xff", "online no");
    g_autoptr(FakeFile) second = file_with("second", "online no");
    get_mark(first);
    get_mark(second);
    g_unlink(TEST_WORK "/ran.paths");
    GList *items = menu_of(first, second);
    g_assert_nonnull(items);
    g_signal_emit_by_name(items->data, "activate");
    /* What was chosen goes on when the menu is gone. */
    nautilus_menu_item_list_free(items);
    for (int i = 0; i < 200 && !g_file_test(TEST_WORK "/ran.paths", G_FILE_TEST_EXISTS); i++) {
        g_usleep(50000);
    }
    g_autofree char *arguments = NULL;
    g_autofree char *paths = NULL;
    gsize length = 0;
    g_autoptr(GError) error = NULL;
    g_file_get_contents(TEST_WORK "/ran.args", &arguments, NULL, &error);
    g_assert_no_error(error);
    g_assert_cmpstr(arguments, ==, "download\n--from-file-manager\n");
    g_file_get_contents(TEST_WORK "/ran.paths", &paths, &length, &error);
    g_assert_no_error(error);
    static const char wanted[] = DRIVE "/--stop\n\xff\0" DRIVE "/second";
    g_assert_cmpmem(paths, length, wanted, sizeof wanted);
}

static int warnings; /* atomic */

static gboolean count_warning(const char *domain, GLogLevelFlags level, const char *message,
                              gpointer data)
{
    g_assert_cmpstr(domain, ==, "AsyaDriveTest");
    g_assert_nonnull(strstr(message, "status 2"));
    g_assert_null(strstr(message, "not-told"));
    g_atomic_int_inc(&warnings);
    return FALSE; /* it doesn't end the test */
}

/* An asya-drive-cli that doesn't know the call: the log says so, without the file's name. */
static void test_not_understood(void)
{
    g_autoptr(FakeFile) file = file_with("not-told", "online no");
    get_mark(file);
    g_test_log_set_fatal_handler(count_warning, NULL);
    g_setenv("ASYA_DRIVE_FAKE_STATUS", "2", TRUE);
    GList *items = menu_of(file, NULL);
    g_assert_nonnull(items);
    g_signal_emit_by_name(items->data, "activate");
    nautilus_menu_item_list_free(items);
    for (int i = 0; i < 200 && g_atomic_int_get(&warnings) == 0; i++) {
        g_usleep(50000);
    }
    g_unsetenv("ASYA_DRIVE_FAKE_STATUS");
    g_assert_cmpint(g_atomic_int_get(&warnings), ==, 1);
}

static void test_column(void)
{
    GList *columns = nautilus_column_provider_get_columns(NAUTILUS_COLUMN_PROVIDER(extension));
    g_assert_cmpuint(g_list_length(columns), ==, 1);
    g_autofree char *attribute = NULL;
    g_autofree char *label = NULL;
    g_object_get(columns->data, "attribute", &attribute, "label", &label, NULL);
    g_assert_cmpstr(attribute, ==, "asya_drive_availability");
    g_assert_cmpstr(label, ==, "Availability");
    g_list_free_full(columns, g_object_unref);
}

/* --- Loading it as Files does ------------------------------------------------------------------ */

typedef GTypeModule TestModule;
typedef GTypeModuleClass TestModuleClass;
static GType test_module_get_type(void);
G_DEFINE_TYPE(TestModule, test_module, G_TYPE_TYPE_MODULE)

static gboolean test_module_load(GTypeModule *module)
{
    nautilus_module_initialize(module);
    return TRUE;
}

static void test_module_unload(GTypeModule *module)
{
}

static void test_module_init(TestModule *module)
{
}

static void test_module_class_init(TestModuleClass *class)
{
    class->load = test_module_load;
    class->unload = test_module_unload;
}

int main(int count, char **arguments)
{
    g_test_init(&count, &arguments, NULL);
    g_setenv("ASYA_DRIVE_FAKE_OUT", TEST_WORK "/ran", TRUE);

    g_autoptr(GError) error = NULL;
    g_assert_no_errno(g_mkdir_with_parents(DRIVE, 0700));
    g_autofree char *mounts = g_strdup_printf(
        "90 22 0:70 / %s rw - fuse.asya-drive asya-drive rw,user_id=%u,group_id=0\n", DRIVE,
        (guint)getuid());
    g_assert_null(strpbrk(DRIVE, " \t\n\\")); /* it would have to be escaped */
    g_file_set_contents(ASYA_DRIVE_MOUNTS, mounts, -1, &error);
    g_assert_no_error(error);

    GTestDBus *bus = g_test_dbus_new(G_TEST_DBUS_NONE);
    g_test_dbus_up(bus);

    GTypeModule *module = g_object_new(test_module_get_type(), NULL);
    g_type_module_set_name(module, "asya-drive-nautilus");
    g_assert_true(g_type_module_use(module));
    const GType *types = NULL;
    int number = 0;
    nautilus_module_list_types(&types, &number);
    g_assert_cmpint(number, ==, 1);
    extension = g_object_new(types[0], NULL);

    g_test_add_func("/marks", test_marks);
    g_test_add_func("/files-of-others", test_files_of_others);
    g_test_add_func("/cancel", test_cancel);
    g_test_add_func("/many", test_many);
    g_test_add_func("/held-up", test_held_up);
    g_test_add_func("/busy-files", test_busy_files);
    g_test_add_func("/end-while-asking", test_end_while_asking);
    g_test_add_func("/signal", test_signal);
    g_test_add_func("/menu", test_menu);
    g_test_add_func("/choosing", test_choosing);
    g_test_add_func("/not-understood", test_not_understood);
    g_test_add_func("/column", test_column);
    int status = g_test_run();

    g_object_unref(extension);
    nautilus_module_shutdown();
    g_test_dbus_stop(bus);
    g_object_unref(bus);
    return status;
}
