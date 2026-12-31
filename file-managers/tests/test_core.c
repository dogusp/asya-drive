/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include "asya_drive_files.h"

#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/xattr.h>
#include <unistd.h>

static int failures;

#define CHECK(condition)                                                                           \
    do {                                                                                           \
        if (!(condition)) {                                                                        \
            fprintf(stderr, "%s:%d: not so: %s\n", __FILE__, __LINE__, #condition);                \
            failures++;                                                                            \
        }                                                                                          \
    } while (0)

#define MUST(condition)                                                                            \
    do {                                                                                           \
        if (!(condition)) {                                                                        \
            fprintf(stderr, "%s:%d: %s: %s\n", __FILE__, __LINE__, #condition, strerror(errno));   \
            exit(1);                                                                               \
        }                                                                                          \
    } while (0)

#define OURS " rw,nosuid,nodev,relatime shared:9 - fuse.asya-drive asya-drive rw,user_id=1000,group_id=1000,default_permissions\n"

static void parse(AdFolders *folders, const char *text)
{
    ad_folders_parse(folders, text, strlen(text), 1000, NULL, NULL);
}

static void folders_of_ours(void)
{
    AdFolders *folders = ad_folders_new("/nonexistent");
    MUST(folders != NULL);
    ad_folders_refresh(folders);
    CHECK(!ad_folders_inside(folders, "/home/u/Drive/a"));

    parse(folders, "22 1 8:1 / / rw - ext4 /dev/sda1 rw\n"
                   "90 22 0:70 / /home/u/Drive" OURS
                   "91 22 0:71 / /home/u/My\\040\\134Drive\\012two" OURS
                   "92 22 0:72 / /home/u/Dr\xff" OURS);
    CHECK(ad_folders_inside(folders, "/home/u/Drive/a"));
    CHECK(ad_folders_inside(folders, "/home/u/Drive/a/"));
    CHECK(ad_folders_inside(folders, "/home/u/Drive/a/b c\n\xfe"));
    CHECK(ad_folders_inside(folders, "/home/u/Drive/..."));
    CHECK(ad_folders_inside(folders, "/home/u/My \\Drive\ntwo/a"));
    CHECK(ad_folders_inside(folders, "/home/u/Dr\xff/a"));
    /* The folder itself, its neighbours, and what isn't plain. */
    CHECK(!ad_folders_inside(folders, "/home/u/Drive"));
    CHECK(!ad_folders_inside(folders, "/home/u/Drive/"));
    CHECK(!ad_folders_inside(folders, "/home/u/Drive2/a"));
    CHECK(!ad_folders_inside(folders, "/home/u"));
    CHECK(!ad_folders_inside(folders, "/"));
    CHECK(!ad_folders_inside(folders, ""));
    CHECK(!ad_folders_inside(folders, "home/u/Drive/a"));
    CHECK(!ad_folders_inside(folders, "/home/u/Drive/../x"));
    CHECK(!ad_folders_inside(folders, "/home/u/Drive/a/.."));
    CHECK(!ad_folders_inside(folders, "/home/u/Drive/./a"));
    CHECK(!ad_folders_inside(folders, "/home/u/Drive//a"));
    CHECK(!ad_folders_inside(folders, NULL));
    CHECK(!ad_folders_inside(NULL, "/home/u/Drive/a"));

    /* SharePoint libraries side by side in the organisation's folder, which is an ordinary one. */
    parse(folders, "90 22 0:70 / /home/u/Drive" OURS
                   "91 22 0:71 / /home/u/Example/Marketing" OURS
                   "92 22 0:72 / /home/u/Example/Marketing\\040-\\040Documents" OURS);
    CHECK(ad_folders_inside(folders, "/home/u/Drive/a"));
    CHECK(ad_folders_inside(folders, "/home/u/Example/Marketing/a"));
    CHECK(ad_folders_inside(folders, "/home/u/Example/Marketing - Documents/a"));
    CHECK(!ad_folders_inside(folders, "/home/u/Example"));
    CHECK(!ad_folders_inside(folders, "/home/u/Example/a"));
    CHECK(!ad_folders_inside(folders, "/home/u/Example/Marketing - Documents"));
    CHECK(!ad_folders_inside(folders, "/home/u/Example/Marketing - Other/a"));
    /* One of them is stopped. */
    parse(folders, "92 22 0:72 / /home/u/Example/Marketing\\040-\\040Documents" OURS);
    CHECK(!ad_folders_inside(folders, "/home/u/Example/Marketing/a"));
    CHECK(ad_folders_inside(folders, "/home/u/Example/Marketing - Documents/a"));

    /* The next list takes the place of the last. */
    parse(folders, "90 22 0:70 / /home/u/Drive" OURS);
    CHECK(ad_folders_inside(folders, "/home/u/Drive/a"));
    parse(folders, "");
    CHECK(!ad_folders_inside(folders, "/home/u/Drive/a"));
    ad_folders_free(folders);
    ad_folders_free(NULL);
}

static void folders_of_others(void)
{
    static const char *const others[] = {
        "90 22 0:70 / /d rw - fuse.sshfs asya-drive rw,user_id=1000\n",
        "90 22 0:70 / /d rw - fuse.asya-drive2 x rw,user_id=1000\n",
        "90 22 0:70 / /d rw - fuse.asya-drive x rw,user_id=1001\n",
        "90 22 0:70 / /d rw - fuse.asya-drive x rw,user_id=10000\n",
        "90 22 0:70 / /d rw - fuse.asya-drive x rw,user_id=\n",
        "90 22 0:70 / /d rw - fuse.asya-drive x rw,user_id=4294968296\n",
        "90 22 0:70 / /d rw - fuse.asya-drive x rw,user_id=99999999999999999999999\n",
        "90 22 0:70 / /d rw - fuse.asya-drive x rw,group_id=1000\n",
        "90 22 0:70 / /d rw - fuse.asya-drive x\n",
        "90 22 0:70 / /d rw fuse.asya-drive x rw,user_id=1000\n",
        "90 22 0:70 /part /d rw - fuse.asya-drive x rw,user_id=1000\n",
        "90 22 0:70 / /d\\000 rw - fuse.asya-drive x rw,user_id=1000\n",
        "90 22 0:70 / d rw - fuse.asya-drive x rw,user_id=1000\n",
        "90 22 0:70 / / rw - fuse.asya-drive x rw,user_id=1000\n",
        "90 22 0:70 / /d",
        "90",
        "\n\n",
    };
    AdFolders *folders = ad_folders_new("/nonexistent");
    MUST(folders != NULL);
    for (size_t i = 0; i < sizeof others / sizeof others[0]; i++) {
        parse(folders, others[i]);
        if (ad_folders_inside(folders, "/d/a")) {
            fprintf(stderr, "taken for ours: %s", others[i]);
            failures++;
        }
    }
    /* What is mounted over ours hides it, and ours over another shows again. */
    parse(folders, "90 22 0:70 / /d" OURS "91 90 0:71 / /d rw - tmpfs tmpfs rw\n");
    CHECK(!ad_folders_inside(folders, "/d/a"));
    parse(folders, "91 90 0:71 / /d rw - tmpfs tmpfs rw\n90 22 0:70 / /d" OURS);
    CHECK(ad_folders_inside(folders, "/d/a"));
    /* So does a mount over a folder above it, made later; the ones made before only carry it. */
    parse(folders, "80 1 8:2 / /m rw - ext4 /dev/sda2 rw\n90 80 0:70 / /m/u/d" OURS);
    CHECK(ad_folders_inside(folders, "/m/u/d/a"));
    parse(folders, "90 22 0:70 / /m/u/d" OURS "91 22 0:71 / /m/v" OURS "92 22 0:72 / /m/u2" OURS
                   "93 22 8:2 / /m/u rw - ext4 /dev/sda2 rw\n");
    CHECK(!ad_folders_inside(folders, "/m/u/d/a"));
    CHECK(ad_folders_inside(folders, "/m/v/a"));
    CHECK(ad_folders_inside(folders, "/m/u2/a"));
    ad_folders_free(folders);
}

static void home_through_a_link(void)
{
    static const char text[] = "90 22 0:70 / /var/home/u/Drive" OURS;
    AdFolders *folders = ad_folders_new("/nonexistent");
    MUST(folders != NULL);
    ad_folders_parse(folders, text, strlen(text), 1000, "/home/u/", "/var/home/u");
    CHECK(ad_folders_inside(folders, "/home/u/Drive/a"));
    CHECK(ad_folders_inside(folders, "/var/home/u/Drive/a"));
    ad_folders_parse(folders, text, strlen(text), 1000, "/home/v", "/var/home/v");
    CHECK(!ad_folders_inside(folders, "/home/v/Drive/a"));
    CHECK(ad_folders_inside(folders, "/var/home/u/Drive/a"));
    ad_folders_parse(folders, text, strlen(text), 1000, "/home/x", "/var/home/u/Dri");
    CHECK(!ad_folders_inside(folders, "/home/xve/a"));
    /* Hidden under both its names. */
    static const char hidden[] = "90 22 0:70 / /var/home/u/Drive" OURS
                                 "91 22 8:2 / /var/home rw - ext4 /dev/sda2 rw\n";
    ad_folders_parse(folders, hidden, strlen(hidden), 1000, "/home/u", "/var/home/u");
    CHECK(!ad_folders_inside(folders, "/home/u/Drive/a"));
    CHECK(!ad_folders_inside(folders, "/var/home/u/Drive/a"));
    ad_folders_free(folders);
}

/* Whatever the text is: no crash, and nothing read beyond its end (run with a sanitizer, and here
 * the text ends right at the end of its own memory). */
static void any_text(void)
{
    static const char bytes[] = " \n\\-/0179,=au\xff\0fuse.asya-drive user_id=1000";
    uint32_t random = 20261230;
    AdFolders *folders = ad_folders_new("/nonexistent");
    MUST(folders != NULL);
    for (int round = 0; round < 20000; round++) {
        random = random * 1664525u + 1013904223u;
        size_t length = (random >> 8) % 200;
        char *text = malloc(length + (length == 0));
        MUST(text != NULL);
        for (size_t i = 0; i < length; i++) {
            random = random * 1664525u + 1013904223u;
            text[i] = bytes[(random >> 8) % (sizeof bytes - 1)];
        }
        ad_folders_parse(folders, text, length, 1000, "/h", "/r");
        ad_folders_inside(folders, "/a/b");
        ad_state_parse(text, length);
        free(text);
    }
    ad_folders_free(folders);
}

static void the_real_list(void)
{
    AdFolders *folders = ad_folders_new("/proc/self/mountinfo");
    MUST(folders != NULL);
    ad_folders_refresh(folders);
    ad_folders_refresh(folders);
    CHECK(!ad_folders_inside(folders, "/proc/self"));
    ad_folders_free(folders);
}

static AdState said(const char *value)
{
    return ad_state_parse(value, strlen(value));
}

static void what_is_said(void)
{
    CHECK(said("online no").place == AD_PLACE_ONLINE);
    CHECK(said("online no").keep == AD_KEEP_NO);
    CHECK(said("partly no").place == AD_PLACE_PARTLY);
    CHECK(said("here kept").keep == AD_KEEP_YES);
    CHECK(said("here kept-by-folder").keep == AD_KEEP_BY_FOLDER);
    CHECK(said("downloading no").place == AD_PLACE_DOWNLOADING);
    CHECK(said("not-synced no").place == AD_PLACE_LOCAL);
    /* Later versions may say more, and what is unknown is nothing. */
    CHECK(said("here kept 12 more").place == AD_PLACE_HERE);
    CHECK(said("here kept 12 more").keep == AD_KEEP_YES);
    CHECK(said("here").keep == AD_KEEP_UNKNOWN);
    CHECK(said("").place == AD_PLACE_UNKNOWN);
    CHECK(said("Online no").place == AD_PLACE_UNKNOWN);
    CHECK(said("onlin no").place == AD_PLACE_UNKNOWN);
    CHECK(said("online\n").place == AD_PLACE_UNKNOWN);
    CHECK(ad_state_mark(said("nonsense no")) == AD_MARK_NONE);

    CHECK(ad_state_mark(said("online no")) == AD_MARK_ONLINE);
    CHECK(ad_state_mark(said("here no")) == AD_MARK_HERE);
    CHECK(ad_state_mark(said("here kept")) == AD_MARK_KEPT);
    CHECK(ad_state_mark(said("here kept-by-folder")) == AD_MARK_KEPT);
    CHECK(ad_state_mark(said("downloading kept")) == AD_MARK_DOWNLOADING);
    /* Always kept, but it isn't here yet. */
    CHECK(ad_state_mark(said("online kept")) == AD_MARK_ONLINE);
    CHECK(ad_state_mark(said("partly kept")) == AD_MARK_NONE);
    CHECK(ad_state_mark(said("not-synced no")) == AD_MARK_NONE);
    CHECK(ad_mark_icon(AD_MARK_NONE) == NULL);
    CHECK(strcmp(ad_state_text(said("partly no")), "Partly on this computer") == 0);
    CHECK(strcmp(ad_state_text(said("not-synced no")), "Doesn't sync") == 0);
    CHECK(ad_state_text(said("nonsense")) == NULL);
}

static AdMenu menu(const char *first, const char *second)
{
    AdState states[2] = {said(first), second != NULL ? said(second) : said("")};
    return ad_menu_for(states, second != NULL ? 2 : 1);
}

static bool same(AdMenu menu, bool download, bool keep, bool stop, bool by_folder, bool free_up)
{
    return menu.download == download && menu.keep == keep && menu.stop_keeping == stop &&
           menu.kept_by_folder == by_folder && menu.free_up == free_up;
}

static void the_menu(void)
{
    CHECK(same(menu("online no", NULL), true, true, false, false, false));
    CHECK(same(menu("here no", NULL), false, true, false, false, true));
    CHECK(same(menu("partly no", NULL), true, true, false, false, true));
    CHECK(same(menu("downloading no", NULL), false, true, false, false, false));
    CHECK(same(menu("here kept", NULL), false, false, true, false, false));
    CHECK(same(menu("online kept", NULL), false, false, true, false, false));
    CHECK(same(menu("here kept-by-folder", NULL), false, false, false, true, false));
    CHECK(same(menu("not-synced no", NULL), false, false, false, false, false));
    /* Nothing known: everything, and the daemon decides. */
    CHECK(same(menu("", NULL), true, true, false, false, true));
    /* Several. */
    CHECK(same(menu("online no", "here no"), true, true, false, false, true));
    CHECK(same(menu("here kept", "online no"), true, true, false, false, false));
    CHECK(same(menu("here kept", "here kept"), false, false, true, false, false));
    CHECK(same(menu("here kept", "here kept-by-folder"), false, false, true, false, false));
    CHECK(same(menu("not-synced no", "online no"), true, true, false, false, false));
    CHECK(same(ad_menu_for(NULL, 0), false, false, false, false, false));
    AdState nothing = {AD_PLACE_NONE, AD_KEEP_UNKNOWN};
    CHECK(same(ad_menu_for(&nothing, 1), false, false, false, false, false));
}

static void make_folders(void)
{
    char path[] = TEST_WORK;
    for (char *slash = strchr(path + 1, '/'); slash != NULL; slash = strchr(slash + 1, '/')) {
        *slash = '\0';
        MUST(mkdir(path, 0700) == 0 || errno == EEXIST);
        *slash = '/';
    }
    MUST(mkdir(path, 0700) == 0 || errno == EEXIST);
}

static void asking_the_file_system(void)
{
    static const char file[] = TEST_WORK "/a \n\xff";
    static const char link[] = TEST_WORK "/link";
    int made = open(file, O_CREAT | O_WRONLY | O_CLOEXEC, 0600);
    MUST(made >= 0);
    close(made);
    unlink(link);
    MUST(symlink(file, link) == 0);
    removexattr(file, AD_ATTRIBUTE);
    CHECK(ad_state_read(file).place == AD_PLACE_NONE);
    MUST(setxattr(file, AD_ATTRIBUTE, "here kept", 9, 0) == 0);
    CHECK(ad_state_read(file).place == AD_PLACE_HERE);
    CHECK(ad_state_read(file).keep == AD_KEEP_YES);
    /* A link is not the file it leads to. */
    CHECK(ad_state_read(link).place == AD_PLACE_NONE);
    CHECK(ad_state_read(TEST_WORK "/missing").place == AD_PLACE_NONE);
    char large[1000];
    memset(large, 'x', sizeof large);
    MUST(setxattr(file, AD_ATTRIBUTE, large, sizeof large, 0) == 0);
    CHECK(ad_state_read(file).place == AD_PLACE_NONE);
}

/* The file's bytes; its length in `length`. */
static char *content(const char *path, size_t *length)
{
    FILE *file = fopen(path, "re");
    MUST(file != NULL);
    struct stat about;
    MUST(fstat(fileno(file), &about) == 0);
    *length = (size_t)about.st_size;
    char *bytes = malloc(*length + 1);
    MUST(bytes != NULL && fread(bytes, 1, *length, file) == *length);
    bytes[*length] = '\0';
    fclose(file);
    return bytes;
}

static void check_run(AdAction action, const char *arguments, const char *const *paths,
                      size_t count)
{
    unlink(TEST_WORK "/ran.args");
    unlink(TEST_WORK "/ran.paths");
    CHECK(ad_run(TEST_CLI, action, paths, count) == 0);
    size_t length;
    char *bytes = content(TEST_WORK "/ran.args", &length);
    CHECK(strcmp(bytes, arguments) == 0);
    free(bytes);
    bytes = content(TEST_WORK "/ran.paths", &length);
    size_t at = 0;
    for (size_t i = 0; i < count; i++) {
        size_t wanted = strlen(paths[i]) + 1;
        if (length - at < wanted || memcmp(bytes + at, paths[i], wanted) != 0) {
            fprintf(stderr, "path %zu did not arrive as it was\n", i);
            failures++;
            break;
        }
        at += wanted;
    }
    CHECK(at == length);
    free(bytes);
}

static void running_the_program(void)
{
    MUST(setenv("ASYA_DRIVE_FAKE_OUT", TEST_WORK "/ran", 1) == 0);
    static const char *const odd[] = {
        "/d/plain", "/d/two\nlines", "/d/--stop", "--stop", "/d/$(touch x);`id` '\"\\ *?", "/d/\xff\xfe", "",
    };
    const size_t odd_count = sizeof odd / sizeof odd[0];
    check_run(AD_ACTION_DOWNLOAD, "download\n--from-file-manager\n", odd, odd_count);
    check_run(AD_ACTION_KEEP, "always-keep\n--from-file-manager\n", odd, odd_count);
    check_run(AD_ACTION_STOP_KEEPING, "always-keep\n--from-file-manager\n--stop\n", odd, odd_count);
    check_run(AD_ACTION_FREE_UP, "free-up\n--from-file-manager\n", odd, odd_count);

    /* A file that is left open for children is not the program's. */
    int left_open = fcntl(STDERR_FILENO, F_DUPFD, 57);
    MUST(left_open == 57);
    check_run(AD_ACTION_DOWNLOAD, "download\n--from-file-manager\n", odd, 1);
    close(left_open);

    /* More than any command line holds, with names around the size of the blocks they are written
     * in. */
    enum { MANY = 3000 };
    const char **many = calloc(MANY, sizeof *many);
    MUST(many != NULL);
    for (size_t i = 0; i < MANY; i++) {
        size_t length = i < 4 ? 16 * 1024 - 2 + i : 1000 + i % 7;
        char *path = malloc(length + 1);
        MUST(path != NULL);
        memset(path, 'a' + (int)(i % 26), length);
        path[0] = '/';
        path[length] = '\0';
        many[i] = path;
    }
    check_run(AD_ACTION_DOWNLOAD, "download\n--from-file-manager\n", many, MANY);
    for (size_t i = 0; i < MANY; i++) {
        free((char *)many[i]);
    }
    free(many);

    MUST(setenv("ASYA_DRIVE_FAKE_STATUS", "3", 1) == 0);
    CHECK(ad_run(TEST_CLI, AD_ACTION_FREE_UP, odd, 1) == 3);
    MUST(setenv("ASYA_DRIVE_FAKE_STATUS", "6", 1) == 0);
    CHECK(ad_run_untold(ad_run(TEST_CLI, AD_ACTION_FREE_UP, odd, 1)));
    MUST(unsetenv("ASYA_DRIVE_FAKE_STATUS") == 0);
    CHECK(ad_run(TEST_WORK "/missing", AD_ACTION_FREE_UP, odd, 1) == -1);
    CHECK(ad_run_untold(-1) && ad_run_untold(2) && ad_run_untold(6));
    CHECK(!ad_run_untold(0) && !ad_run_untold(1) && !ad_run_untold(3) && !ad_run_untold(5));
    CHECK(ad_run(TEST_CLI, AD_ACTION_FREE_UP, NULL, 0) == -1);
    CHECK(ad_program_here(TEST_CLI));
    CHECK(!ad_program_here(TEST_WORK "/missing"));
}

int main(void)
{
    make_folders();
    folders_of_ours();
    folders_of_others();
    home_through_a_link();
    any_text();
    the_real_list();
    what_is_said();
    the_menu();
    asking_the_file_system();
    running_the_program();
    if (failures > 0) {
        fprintf(stderr, "%d failed\n", failures);
        return 1;
    }
    puts("all passed");
    return 0;
}
