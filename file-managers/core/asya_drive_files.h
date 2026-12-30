/* SPDX-License-Identifier: GPL-3.0-or-later
 *
 * What the add-ons for Dolphin and GNOME Files share. It knows three things: where folders of ours
 * are that show files which are not downloaded, what our file system says of one file in them, and
 * how to hand a list of files to asya-drive-cli. Everything else is the daemon's.
 *
 * It is loaded into somebody else's program, so: plain C without a library, no global state, no
 * signal handler, no exit, no output. Names are bytes, never text.
 */
#ifndef ASYA_DRIVE_FILES_H
#define ASYA_DRIVE_FILES_H

#include <stdbool.h>
#include <stddef.h>
#include <sys/types.h>

#ifdef __cplusplus
extern "C" {
#endif

/* The attribute our file system answers for each file and folder below a folder of ours. It is
 * answered by name only and never listed, so no copy of a file carries it. */
#define AD_ATTRIBUTE "user.asya-drive.state"
/* The file system type our mounts have in /proc/self/mountinfo. */
#define AD_FILE_SYSTEM "fuse.asya-drive"
/* The signal that says that something changed. It carries an account's id, which nobody here reads. */
#define AD_BUS_PATH "/io/github/dogusp/AsyaDrive/Daemon"
#define AD_BUS_INTERFACE "io.github.dogusp.AsyaDrive.Daemon1"
#define AD_BUS_SIGNAL "FilesHereChanged"

/* --- Where our folders are -------------------------------------------------------------------- */

/* The list of our mounted folders. To be used by one thread. */
typedef struct AdFolders AdFolders;

/* `mounts` is /proc/self/mountinfo, or a file in its format in the tests. The
 * functions below take the NULL it gives without memory: then there are simply no folders. */
AdFolders *ad_folders_new(const char *mounts);
void ad_folders_free(AdFolders *folders);

/* Reads the list again when a mount has come or gone since. Asks the kernel's list only, never the
 * folders themselves, so a file system that doesn't answer cannot hold it up. */
void ad_folders_refresh(AdFolders *folders);

/* Whether `path` is below one of our folders. The folder itself is not: it has the account's own
 * settings in Asya Drive. A path that isn't absolute and plain ("..", "//") is not. */
bool ad_folders_inside(const AdFolders *folders, const char *path);

/* For ad_folders_refresh and the tests: takes the folders out of the text of a mountinfo file. `home`
 * is the user's home folder as programs name it, `real_home` as the kernel does; both may be
 * NULL. */
void ad_folders_parse(AdFolders *folders, const char *text, size_t length, uid_t user,
                      const char *home, const char *real_home);

/* --- What is said of a file ------------------------------------------------------------------- */

typedef enum {
    AD_PLACE_UNKNOWN = 0, /* not asked yet, or a word a newer Asya Drive says */
    AD_PLACE_NONE,        /* nothing is said of it: no mark and no menu */
    AD_PLACE_ONLINE,      /* online only; of a folder: everything in it */
    AD_PLACE_PARTLY,      /* a folder with both in it */
    AD_PLACE_HERE,        /* on this computer; of a folder: everything in it */
    AD_PLACE_DOWNLOADING,
    AD_PLACE_LOCAL,       /* does not sync, so it is always here */
} AdPlace;

typedef enum {
    AD_KEEP_UNKNOWN = 0,
    AD_KEEP_NO,
    AD_KEEP_YES,       /* always kept, chosen for this very file or folder */
    AD_KEEP_BY_FOLDER, /* always kept because a folder above it is */
} AdKeep;

typedef struct {
    AdPlace place;
    AdKeep keep;
} AdState;

typedef enum {
    AD_MARK_NONE = 0,
    AD_MARK_ONLINE,
    AD_MARK_HERE,
    AD_MARK_KEPT,
    AD_MARK_DOWNLOADING,
} AdMark;

/* The attribute's value: "<place> <keep>", further words are for later versions. */
AdState ad_state_parse(const char *value, size_t length);

/* Asks our file system. It MAY BLOCK for as long as the file system likes: never on a thread that
 * draws. It opens nothing and follows no link. */
AdState ad_state_read(const char *path);

AdMark ad_state_mark(AdState state);

/* The mark's icon, "emblem-asya-drive-…"; NULL for none. */
const char *ad_mark_icon(AdMark mark);
/* The same in words, for a column; NULL when there is nothing to say. */
const char *ad_state_text(AdState state);

/* --- The menu --------------------------------------------------------------------------------- */

typedef enum {
    AD_ACTION_DOWNLOAD = 0,
    AD_ACTION_KEEP,
    AD_ACTION_STOP_KEEPING,
    AD_ACTION_FREE_UP,
} AdAction;

typedef struct {
    bool download;
    bool keep;
    bool stop_keeping;   /* in the place of `keep` */
    bool kept_by_folder; /* a line that can't be chosen, and says why `keep` is not there */
    bool free_up;
} AdMenu;

#define AD_KEPT_BY_FOLDER_TEXT "Always kept with its folder"

AdMenu ad_menu_for(const AdState *states, size_t count);
const char *ad_action_text(AdAction action);

/* --- Telling the daemon ----------------------------------------------------------------------- */

/* Whether the program is there. */
bool ad_program_here(const char *program);

/* The exit status of a call the program doesn't understand: it is older than the add-on. */
#define AD_NOT_UNDERSTOOD 2

/* The exit status of a call that failed when no notification could be shown either. */
#define AD_NOT_TOLD 6

/* Whether nobody has told the user what became of ad_run: the program never got to it, or could not
 * tell. What else it could not do, it or the background service has told. */
static inline bool ad_run_untold(int status)
{
    return status == -1 || status == AD_NOT_UNDERSTOOD || status == AD_NOT_TOLD;
}

/* Runs `program` for the files and waits for it: never on a thread that draws. The paths go through
 * its standard input, each ended by a NUL byte, so a name is never an option, never cut, never read
 * by a shell and never too long. The program is on its own: it goes on when the file manager ends.
 * Its exit status, or -1 when it could not be started or was killed. */
int ad_run(const char *program, AdAction action, const char *const *paths, size_t count);

#ifdef __cplusplus
}
#endif

#endif
