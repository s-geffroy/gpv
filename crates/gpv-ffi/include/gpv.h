/*
 * gpv.h -- C ABI of GP-V, the chess game database engine (AAPI02).
 *
 * Rules (docs/ABI-C.md):
 * - Handles (gpv_base, gpv_cancel) are opaque; the library allocates and
 *   frees them.
 * - Every fallible call returns a GPV_* status, GPV_OK (0) on success.
 *   gpv_last_error() gives the message of the last failure on the
 *   calling thread, valid until the next gpv_* call on that thread.
 * - A string or buffer the library returns belongs to the caller, who
 *   frees it with gpv_free_string / gpv_free_bytes. Strings passed in
 *   are UTF-8, NUL-terminated, borrowed for the call only.
 * - No panic crosses this boundary: it becomes GPV_PANIC.
 * - A gpv_base may be used from several threads at once: reads run in
 *   parallel, writes one at a time. A handle belongs to the process that
 *   opened it: after fork(), the child gets GPV_FORKED (it may still
 *   call gpv_close, which leaves the parent's lock alone).
 * - Results are JSON documents (UTF-8), described in docs/VQL.md and
 *   docs/ABI-C.md.
 *
 * ABI version 0.2 (0.2 added gpv_language and gpv_content). Before 1.0 nothing is guaranteed between versions.
 */
#ifndef GPV_H
#define GPV_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define GPV_ABI_VERSION_MAJOR 0
#define GPV_ABI_VERSION_MINOR 2
#define GPV_ABI_VERSION ((GPV_ABI_VERSION_MAJOR << 16) | GPV_ABI_VERSION_MINOR)

/* Status codes. */
#define GPV_OK 0
#define GPV_INVALID 1    /* invalid argument, operation or option */
#define GPV_IO 2         /* input/output error */
#define GPV_CORRUPT 3    /* corrupted base, never repaired silently */
#define GPV_VERSION 4    /* unsupported format version */
#define GPV_LOCKED 5     /* another writer holds the base */
#define GPV_STALE 6      /* prepared on a generation no longer current */
#define GPV_CONFLICT 7   /* a uniqueness policy refused the operation */
#define GPV_DISK_FULL 8  /* not enough free space; nothing written */
#define GPV_OVERFLOW 9   /* an identifier counter would overflow */
#define GPV_SYNTAX 10    /* VQL syntax error */
#define GPV_CURSOR 11    /* cursor of another query or generation */
#define GPV_BUDGET 12    /* budget exhausted, no partial result asked */
#define GPV_INTEGRITY 13 /* two ways of answering disagree */
#define GPV_CANCELLED 14 /* stopped through a gpv_cancel */
#define GPV_NOT_FOUND 15 /* no such object */
#define GPV_NULL 16      /* a required pointer was null */
#define GPV_UTF8 17      /* a string was not valid UTF-8 */
#define GPV_FORKED 18    /* handle opened by another process */
#define GPV_PANIC 19     /* internal panic caught; handle may be unusable */

/* gpv_open flags. */
#define GPV_OPEN_READ 0u
#define GPV_OPEN_WRITE 1u

typedef struct GpvBase gpv_base;
typedef struct GpvCancel gpv_cancel;

/* Versions and errors */
uint32_t gpv_abi_version(void);
uint32_t gpv_format_version(void);
const char *gpv_library_version(void);
const char *gpv_last_error(void);
void gpv_free_string(char *s);
void gpv_free_bytes(uint8_t *p, size_t len);

/* Opening */
int32_t gpv_create(const char *path);
int32_t gpv_open(const char *path, uint32_t flags, gpv_base **out);
void gpv_close(gpv_base *h);
int32_t gpv_generation(const gpv_base *h, uint64_t *out);

/* Discovery. gpv_language: VQL described for a program (rules,
 * conditions, examples, grammar); needs no base. gpv_content: what the
 * base holds (games, dates, results, the data games give); GPV_INVALID if
 * the base must be reindexed first. docs/HTTP.md, 2 bis. */
int32_t gpv_language(char **out_json);
int32_t gpv_content(const gpv_base *h, char **out_json);

/* Administration (non-destructive) */
int32_t gpv_stat(const gpv_base *h, char **out_json);
int32_t gpv_verify(const gpv_base *h, char **out_json);
int32_t gpv_backup(const gpv_base *h, const char *dest, char **out_json);

/* Import (writer handle). options_json may be NULL:
 * {"origin": str, "partial": bool, "keep_prefix": bool, "batch_mib": n} */
int32_t gpv_import(const gpv_base *h, const uint8_t *data, size_t len,
                   const char *options_json, char **out_json);
int32_t gpv_import_file(const gpv_base *h, const char *path,
                        const char *options_json, char **out_json);

/* Queries. options_json may be NULL: {"ir": bool, "after": str,
 * "reference": bool, "budget": n, "partial": bool, "certify": bool,
 * "verify": "none" | "sample" | "full" (K22, default "sample"),
 * "seed": n, "unknown": bool, "all": bool}. cancel may be NULL. */
gpv_cancel *gpv_cancel_new(void);
void gpv_cancel_set(const gpv_cancel *c);
void gpv_cancel_reset(const gpv_cancel *c);
void gpv_cancel_free(gpv_cancel *c);
int32_t gpv_query(const gpv_base *h, const char *text, const char *options_json,
                  const gpv_cancel *cancel, char **out_json);
int32_t gpv_game(const gpv_base *h, uint64_t version, uint8_t **out,
                 size_t *out_len);

/* Curation (writer handle): op_json is one journal operation. */
int32_t gpv_curate(const gpv_base *h, uint64_t expected_generation,
                   const char *op_json, const char *author, const char *reason,
                   char **out_json);

/* Packages. options_json may be NULL:
 * {"no_sources": bool, "notice": str, "key_hex": str} */
int32_t gpv_package(const gpv_base *h, const char *dest,
                    const char *options_json, char **out_json);
int32_t gpv_delta(const gpv_base *h, const char *from, const char *dest,
                  const char *options_json, char **out_json);
int32_t gpv_apply_delta(const gpv_base *h, const char *delta,
                        const char *trusted_hex, char **out_json);
int32_t gpv_unpack(const char *package, const char *dest);

#ifdef __cplusplus
}
#endif

#endif /* GPV_H */
