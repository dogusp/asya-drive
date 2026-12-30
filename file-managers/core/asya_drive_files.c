/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include "asya_drive_files.h"

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <spawn.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <sys/xattr.h>
#include <unistd.h>

extern char **environ;

/* --- Where our folders are -------------------------------------------------------------------- */

/* A list of mounts longer than this is not read: it would be megabytes on the drawing thread. */
#define MOUNTS_MOST ((size_t)16 * 1024 * 1024)

struct AdFolders {
    int file; /* -1 without one */
    bool read;
    char **paths;
    size_t count;
};

typedef struct {
    const char *start;
    size_t length;
} Field;

static void forget_all(AdFolders *folders)
{
    for (size_t i = 0; i < folders->count; i++) {
        free(folders->paths[i]);
    }
    free(folders->paths);
    folders->paths = NULL;
    folders->count = 0;
}

/* Takes over `path`, and frees it when it can't be kept. */
static void add_path(AdFolders *folders, char *path)
{
    if (path == NULL) {
        return;
    }
    char **more = realloc(folders->paths, (folders->count + 1) * sizeof *more);
    if (more == NULL) {
        free(path);
        return;
    }
    folders->paths = more;
    folders->paths[folders->count++] = path;
}

/* Forgets `path` and what is below it. */
static void drop_from(AdFolders *folders, const char *path)
{
    size_t kept = 0, length = strlen(path);
    for (size_t i = 0; i < folders->count; i++) {
        char after = strncmp(folders->paths[i], path, length) == 0 ? folders->paths[i][length] : 'x';
        if (after == '\0' || after == '/') {
            free(folders->paths[i]);
        } else {
            folders->paths[kept++] = folders->paths[i];
        }
    }
    folders->count = kept;
}

/* The next word of the line; the words are divided by single spaces. */
static bool next_field(const char **at, const char *end, Field *field)
{
    if (*at >= end) {
        return false;
    }
    const char *space = memchr(*at, ' ', (size_t)(end - *at));
    const char *stop = space != NULL ? space : end;
    field->start = *at;
    field->length = (size_t)(stop - *at);
    *at = space != NULL ? space + 1 : end;
    return true;
}

static bool field_is(Field field, const char *text)
{
    return field.length == strlen(text) && memcmp(field.start, text, field.length) == 0;
}

static bool octal(char byte)
{
    return byte >= '0' && byte <= '7';
}

/* The kernel writes space, tab, newline and backslash as "\040" and so on. NULL when it can't be a
 * path. */
static char *unescape(Field field)
{
    char *path = malloc(field.length + 1);
    if (path == NULL) {
        return NULL;
    }
    size_t length = 0;
    for (size_t i = 0; i < field.length; i++) {
        char byte = field.start[i];
        if (byte == '\\' && field.length - i > 3 && octal(field.start[i + 1]) &&
            octal(field.start[i + 2]) && octal(field.start[i + 3])) {
            int value = (field.start[i + 1] - '0') * 64 + (field.start[i + 2] - '0') * 8 +
                        (field.start[i + 3] - '0');
            byte = (char)(unsigned char)value;
            i += 3;
        }
        if (byte == '\0') {
            free(path);
            return NULL;
        }
        path[length++] = byte;
    }
    path[length] = '\0';
    if (path[0] != '/' || length < 2) {
        free(path);
        return NULL;
    }
    return path;
}

/* Whether FUSE's options say that this user made the mount. */
static bool mounted_by(Field options, uid_t user)
{
    static const char name[] = "user_id=";
    const size_t name_length = sizeof name - 1;
    const char *at = options.start;
    const char *end = options.start + options.length;
    while (at < end) {
        const char *comma = memchr(at, ',', (size_t)(end - at));
        const char *stop = comma != NULL ? comma : end;
        if ((size_t)(stop - at) > name_length && memcmp(at, name, name_length) == 0) {
            uint64_t value = 0;
            for (const char *digit = at + name_length; digit < stop; digit++) {
                if (*digit < '0' || *digit > '9' || value > UINT32_MAX) {
                    return false;
                }
                value = value * 10 + (uint64_t)(*digit - '0');
            }
            return value == (uint64_t)user;
        }
        at = comma != NULL ? comma + 1 : end;
    }
    return false;
}

/* `path` under `home` when it is under `real_home` (a home folder that is reached through a link, as
 * on Fedora's Atomic desktops); else NULL. */
static char *as_home(const char *path, const char *home, const char *real_home)
{
    if (home == NULL || real_home == NULL || home[0] != '/' || strcmp(home, real_home) == 0) {
        return NULL;
    }
    size_t real_length = strlen(real_home);
    size_t home_length = strlen(home);
    while (home_length > 1 && home[home_length - 1] == '/') {
        home_length--;
    }
    if (real_length < 2 || home_length < 2 || strncmp(path, real_home, real_length) != 0 ||
        path[real_length] != '/') {
        return NULL;
    }
    const char *rest = path + real_length;
    size_t rest_length = strlen(rest);
    char *named = malloc(home_length + rest_length + 1);
    if (named != NULL) {
        memcpy(named, home, home_length);
        memcpy(named + home_length, rest, rest_length + 1);
    }
    return named;
}

static void parse_line(AdFolders *folders, const char *line, const char *end, uid_t user)
{
    /* id parent major:minor root mount-point options [more…] - type source super-options */
    Field root = {0}, place = {0}, field = {0}, type = {0}, options = {0};
    const char *at = line;
    if (!next_field(&at, end, &field) || !next_field(&at, end, &field) ||
        !next_field(&at, end, &field) || !next_field(&at, end, &root) ||
        !next_field(&at, end, &place) || !next_field(&at, end, &field)) {
        return;
    }
    do {
        if (!next_field(&at, end, &field)) {
            return;
        }
    } while (!field_is(field, "-"));
    if (!next_field(&at, end, &type) || !next_field(&at, end, &field) ||
        !next_field(&at, end, &options)) {
        return;
    }
    char *path = unescape(place);
    if (path == NULL) {
        return;
    }
    /* The kernel lists the mounts in the order they were made: one at the same place, or at a folder
     * above it, hides what was there. */
    drop_from(folders, path);
    if (field_is(type, AD_FILE_SYSTEM) && field_is(root, "/") && mounted_by(options, user)) {
        add_path(folders, path);
    } else {
        free(path);
    }
}

void ad_folders_parse(AdFolders *folders, const char *text, size_t length, uid_t user,
                      const char *home, const char *real_home)
{
    forget_all(folders);
    const char *end = text + length;
    while (text < end) {
        const char *newline = memchr(text, '\n', (size_t)(end - text));
        const char *stop = newline != NULL ? newline : end;
        parse_line(folders, text, stop, user);
        text = newline != NULL ? newline + 1 : end;
    }
    /* Last, when it is certain which of them can be reached. */
    for (size_t i = 0, count = folders->count; i < count; i++) {
        add_path(folders, as_home(folders->paths[i], home, real_home));
    }
}

AdFolders *ad_folders_new(const char *mounts)
{
    AdFolders *folders = calloc(1, sizeof *folders);
    if (folders != NULL) {
        folders->file = open(mounts, O_RDONLY | O_CLOEXEC);
    }
    return folders;
}

void ad_folders_free(AdFolders *folders)
{
    if (folders == NULL) {
        return;
    }
    forget_all(folders);
    if (folders->file >= 0) {
        close(folders->file);
    }
    free(folders);
}

/* The whole file from its start; NULL when it can't be read. */
static char *read_all(int file, size_t *length)
{
    if (lseek(file, 0, SEEK_SET) != 0) {
        return NULL;
    }
    size_t size = 0, room = 0;
    char *text = NULL;
    for (;;) {
        if (room - size < 4096) {
            size_t wanted = room == 0 ? (size_t)32 * 1024 : room * 2;
            char *more = wanted <= MOUNTS_MOST ? realloc(text, wanted) : NULL;
            if (more == NULL) {
                free(text);
                return NULL;
            }
            text = more;
            room = wanted;
        }
        ssize_t got = read(file, text + size, room - size);
        if (got < 0 && errno == EINTR) {
            continue;
        }
        if (got < 0) {
            free(text);
            return NULL;
        }
        if (got == 0) {
            *length = size;
            return text;
        }
        size += (size_t)got;
    }
}

void ad_folders_refresh(AdFolders *folders)
{
    if (folders == NULL || folders->file < 0) {
        return;
    }
    /* The kernel says POLLPRI and POLLERR once for each change (proc_pid_mountinfo(5)). */
    struct pollfd changed = {.fd = folders->file, .events = POLLPRI};
    bool news = poll(&changed, 1, 0) > 0 && (changed.revents & (POLLPRI | POLLERR)) != 0;
    if (folders->read && !news) {
        return;
    }
    size_t length = 0;
    char *text = read_all(folders->file, &length);
    if (text == NULL) {
        forget_all(folders);
        folders->read = false;
        return;
    }
    folders->read = true;
    /* Only when there is something of ours is the home folder looked at. */
    if (memmem(text, length, AD_FILE_SYSTEM, strlen(AD_FILE_SYSTEM)) == NULL) {
        forget_all(folders);
    } else {
        const char *home = getenv("HOME");
        char *real_home = home != NULL && home[0] == '/' ? realpath(home, NULL) : NULL;
        ad_folders_parse(folders, text, length, getuid(), home, real_home);
        free(real_home);
    }
    free(text);
}

/* No empty part, no "." and no ".."; one slash at the end is allowed. */
static bool plain(const char *path)
{
    if (path[0] != '/') {
        return false;
    }
    while (*path == '/') {
        path++;
        if (*path == '\0') {
            return true;
        }
        size_t length = strcspn(path, "/");
        if (length == 0 || (length == 1 && path[0] == '.') ||
            (length == 2 && path[0] == '.' && path[1] == '.')) {
            return false;
        }
        path += length;
    }
    return true;
}

bool ad_folders_inside(const AdFolders *folders, const char *path)
{
    if (folders == NULL || path == NULL) {
        return false;
    }
    for (size_t i = 0; i < folders->count; i++) {
        size_t length = strlen(folders->paths[i]);
        if (strncmp(path, folders->paths[i], length) == 0 && path[length] == '/' &&
            path[length + 1] != '\0') {
            return plain(path);
        }
    }
    return false;
}

/* --- What is said of a file ------------------------------------------------------------------- */

static AdPlace place_from(Field word)
{
    static const struct {
        const char *word;
        AdPlace place;
    } known[] = {
        {"online", AD_PLACE_ONLINE},           {"partly", AD_PLACE_PARTLY},
        {"here", AD_PLACE_HERE},               {"downloading", AD_PLACE_DOWNLOADING},
        {"not-synced", AD_PLACE_LOCAL},
    };
    for (size_t i = 0; i < sizeof known / sizeof known[0]; i++) {
        if (field_is(word, known[i].word)) {
            return known[i].place;
        }
    }
    return AD_PLACE_UNKNOWN;
}

static AdKeep keep_from(Field word)
{
    if (field_is(word, "no")) {
        return AD_KEEP_NO;
    }
    if (field_is(word, "kept")) {
        return AD_KEEP_YES;
    }
    if (field_is(word, "kept-by-folder")) {
        return AD_KEEP_BY_FOLDER;
    }
    return AD_KEEP_UNKNOWN;
}

AdState ad_state_parse(const char *value, size_t length)
{
    AdState state = {AD_PLACE_UNKNOWN, AD_KEEP_UNKNOWN};
    const char *at = value;
    const char *end = value + length;
    Field word = {0};
    if (next_field(&at, end, &word)) {
        state.place = place_from(word);
    }
    if (next_field(&at, end, &word)) {
        state.keep = keep_from(word);
    }
    return state;
}

AdState ad_state_read(const char *path)
{
    char value[256];
    ssize_t length;
    do {
        length = lgetxattr(path, AD_ATTRIBUTE, value, sizeof value);
    } while (length < 0 && errno == EINTR);
    if (length < 0) {
        return (AdState){AD_PLACE_NONE, AD_KEEP_UNKNOWN};
    }
    return ad_state_parse(value, (size_t)length);
}

AdMark ad_state_mark(AdState state)
{
    switch (state.place) {
    case AD_PLACE_ONLINE:
        return AD_MARK_ONLINE;
    case AD_PLACE_DOWNLOADING:
        return AD_MARK_DOWNLOADING;
    case AD_PLACE_HERE:
        /* Kept but not here yet is no "always kept": it would not open without the internet. */
        return state.keep == AD_KEEP_YES || state.keep == AD_KEEP_BY_FOLDER ? AD_MARK_KEPT
                                                                            : AD_MARK_HERE;
    case AD_PLACE_UNKNOWN:
    case AD_PLACE_NONE:
    case AD_PLACE_PARTLY:
    case AD_PLACE_LOCAL:
        break;
    }
    return AD_MARK_NONE;
}

const char *ad_mark_icon(AdMark mark)
{
    switch (mark) {
    case AD_MARK_ONLINE:
        return "emblem-asya-drive-online";
    case AD_MARK_HERE:
        return "emblem-asya-drive-here";
    case AD_MARK_KEPT:
        return "emblem-asya-drive-kept";
    case AD_MARK_DOWNLOADING:
        return "emblem-asya-drive-downloading";
    case AD_MARK_NONE:
        break;
    }
    return NULL;
}

const char *ad_state_text(AdState state)
{
    switch (ad_state_mark(state)) {
    case AD_MARK_ONLINE:
        return "Online only";
    case AD_MARK_HERE:
        return "On this computer";
    case AD_MARK_KEPT:
        return "Always kept";
    case AD_MARK_DOWNLOADING:
        return "Downloading";
    case AD_MARK_NONE:
        break;
    }
    if (state.place == AD_PLACE_PARTLY) {
        return "Partly on this computer";
    }
    return state.place == AD_PLACE_LOCAL ? "Doesn't sync" : NULL;
}

/* --- The menu --------------------------------------------------------------------------------- */

AdMenu ad_menu_for(const AdState *states, size_t count)
{
    AdMenu menu = {0};
    bool kept = false;
    for (size_t i = 0; i < count; i++) {
        AdState state = states[i];
        if (state.place == AD_PLACE_NONE || state.place == AD_PLACE_LOCAL) {
            continue;
        }
        if (state.keep == AD_KEEP_YES) {
            kept = true;
            continue;
        }
        if (state.keep == AD_KEEP_BY_FOLDER) {
            menu.kept_by_folder = true;
            continue;
        }
        menu.keep = true;
        menu.download |= state.place != AD_PLACE_HERE && state.place != AD_PLACE_DOWNLOADING;
        menu.free_up |= state.place != AD_PLACE_ONLINE && state.place != AD_PLACE_DOWNLOADING;
    }
    menu.stop_keeping = kept && !menu.keep;
    menu.kept_by_folder = menu.kept_by_folder && !menu.keep && !menu.stop_keeping;
    return menu;
}

const char *ad_action_text(AdAction action)
{
    switch (action) {
    case AD_ACTION_DOWNLOAD:
        return "Download now";
    case AD_ACTION_KEEP:
        return "Always keep on this device";
    case AD_ACTION_STOP_KEEPING:
        return "Stop always keeping on this device";
    case AD_ACTION_FREE_UP:
        return "Free up space";
    }
    return "";
}

/* --- Telling the daemon ----------------------------------------------------------------------- */

bool ad_program_here(const char *program)
{
    return access(program, X_OK) == 0;
}

static bool write_all(int file, const char *bytes, size_t length)
{
    while (length > 0) {
        ssize_t done = write(file, bytes, length);
        if (done < 0 && errno == EINTR) {
            continue;
        }
        if (done <= 0) {
            return false;
        }
        bytes += done;
        length -= (size_t)done;
    }
    return true;
}

/* The paths in memory of their own, as a file: a pipe would have to be fed while the program runs. */
static int paths_file(const char *const *paths, size_t count)
{
    int file = memfd_create("asya-drive-paths", MFD_CLOEXEC);
    if (file < 0) {
        return -1;
    }
    char block[16 * 1024];
    size_t used = 0;
    for (size_t i = 0; i < count; i++) {
        size_t length = strlen(paths[i]) + 1;
        if (length > sizeof block - used) {
            if (!write_all(file, block, used)) {
                close(file);
                return -1;
            }
            used = 0;
        }
        if (length > sizeof block) {
            if (!write_all(file, paths[i], length)) {
                close(file);
                return -1;
            }
            continue;
        }
        memcpy(block + used, paths[i], length);
        used += length;
    }
    if (!write_all(file, block, used) || lseek(file, 0, SEEK_SET) != 0) {
        close(file);
        return -1;
    }
    return file;
}

/* Whatever the file manager has open and forgot to close for its children stays its own. */
static int close_the_rest(posix_spawn_file_actions_t *files)
{
#ifdef __GLIBC__
#if __GLIBC_PREREQ(2, 34)
    return posix_spawn_file_actions_addclosefrom_np(files, STDERR_FILENO + 1);
#endif
#endif
    (void)files;
    return 0;
}

static int spawn(const char *program, char *const arguments[], int input, pid_t *child)
{
    posix_spawn_file_actions_t files;
    int error = posix_spawn_file_actions_init(&files);
    if (error != 0) {
        return error;
    }
    posix_spawnattr_t attributes;
    error = posix_spawnattr_init(&attributes);
    if (error != 0) {
        posix_spawn_file_actions_destroy(&files);
        return error;
    }
    sigset_t none, ordinary;
    sigemptyset(&none);
    sigemptyset(&ordinary);
    static const int signals[] = {SIGHUP, SIGINT, SIGQUIT, SIGPIPE, SIGTERM, SIGCHLD};
    for (size_t i = 0; i < sizeof signals / sizeof signals[0]; i++) {
        sigaddset(&ordinary, signals[i]);
    }
    if ((error = posix_spawn_file_actions_adddup2(&files, input, STDIN_FILENO)) == 0 &&
        (error = posix_spawn_file_actions_addopen(&files, STDOUT_FILENO, "/dev/null", O_WRONLY,
                                                  0)) == 0 &&
        (error = posix_spawn_file_actions_addopen(&files, STDERR_FILENO, "/dev/null", O_WRONLY,
                                                  0)) == 0 &&
        (error = close_the_rest(&files)) == 0 &&
        (error = posix_spawnattr_setsigmask(&attributes, &none)) == 0 &&
        (error = posix_spawnattr_setsigdefault(&attributes, &ordinary)) == 0 &&
        (error = posix_spawnattr_setflags(&attributes, POSIX_SPAWN_SETSIGMASK |
                                                           POSIX_SPAWN_SETSIGDEF |
                                                           POSIX_SPAWN_SETSID)) == 0) {
        error = posix_spawn(child, program, &files, &attributes, arguments, environ);
    }
    posix_spawnattr_destroy(&attributes);
    posix_spawn_file_actions_destroy(&files);
    return error;
}

int ad_run(const char *program, AdAction action, const char *const *paths, size_t count)
{
    static const char *const words[][2] = {
        [AD_ACTION_DOWNLOAD] = {"download", NULL},
        [AD_ACTION_KEEP] = {"always-keep", NULL},
        [AD_ACTION_STOP_KEEPING] = {"always-keep", "--stop"},
        [AD_ACTION_FREE_UP] = {"free-up", NULL},
    };
    if (count == 0 || (size_t)action >= sizeof words / sizeof words[0]) {
        return -1;
    }
    int input = paths_file(paths, count);
    if (input < 0) {
        return -1;
    }
    /* posix_spawn takes them as `char *` and does not write to them. */
    char *arguments[5] = {(char *)program, (char *)words[action][0], (char *)"--from-file-manager",
                          (char *)words[action][1], NULL};
    pid_t child = -1;
    int error = spawn(program, arguments, input, &child);
    close(input);
    if (error != 0) {
        return -1;
    }
    int status = 0;
    pid_t ended;
    do {
        ended = waitpid(child, &status, 0);
    } while (ended < 0 && errno == EINTR);
    return ended == child && WIFEXITED(status) ? WEXITSTATUS(status) : -1;
}
