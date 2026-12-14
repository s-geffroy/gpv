/*
 * Acceptance program of the C ABI (AT41, S3.8): only gpv.h is used.
 * Usage: abi_test WORKDIR   (WORKDIR must not exist yet)
 * Run under AddressSanitizer / LeakSanitizer by tests/abi/run.sh.
 */
#include "gpv.h"

#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

static int failures = 0;

#define CHECK(cond, what)                                                       \
  do {                                                                          \
    if (!(cond)) {                                                              \
      const char *e = gpv_last_error();                                         \
      fprintf(stderr, "FAIL %s:%d %s (%s)\n", __FILE__, __LINE__, what,         \
              e ? e : "no message");                                            \
      failures++;                                                               \
    }                                                                           \
  } while (0)

#define EXPECT(call, code) CHECK((call) == (code), #call)

static const char PGN[] =
    "[Event \"ABI\"]\n[White \"Alpha, A\"]\n[Black \"Beta, B\"]\n"
    "[Date \"2001.01.01\"]\n[Result \"1-0\"]\n\n"
    "1. e4 e5 2. Qh5 Nc6 3. Bc4 Nf6 4. Qxf7# 1-0\n\n"
    "[Event \"ABI\"]\n[White \"Gamma, C\"]\n[Black \"Alpha, A\"]\n"
    "[Date \"2002.02.02\"]\n[Result \"0-1\"]\n\n"
    "1. f3 e5 2. g4 Qh4# 0-1\n\n"
    "[Event \"ABI\"]\n[White \"Beta, B\"]\n[Black \"Gamma, C\"]\n"
    "[Date \"2003.03.03\"]\n[Result \"1/2-1/2\"]\n\n"
    "1. d4 d5 2. c4 e6 1/2-1/2\n\n"
    "[Event \"ABI\"]\n[White \"Alpha, A\"]\n[Black \"Gamma, C\"]\n"
    "[Result \"*\"]\n\n"
    "1. e4 c5 2. Nf3 d6 *\n";

/* Value of "key":"..." in a JSON text, copied into buf; 0 if absent. */
static int json_string(const char *json, const char *key, char *buf, size_t n) {
  char pat[64];
  snprintf(pat, sizeof pat, "\"%s\":\"", key);
  const char *p = strstr(json, pat);
  if (!p) return 0;
  p += strlen(pat);
  const char *q = strchr(p, '"');
  if (!q || (size_t)(q - p) >= n) return 0;
  memcpy(buf, p, (size_t)(q - p));
  buf[q - p] = 0;
  return 1;
}

/* Number of occurrences of a substring. */
static int count(const char *s, const char *needle) {
  int k = 0;
  for (const char *p = s; (p = strstr(p, needle)) != NULL; p += strlen(needle)) k++;
  return k;
}

struct worker {
  gpv_base *base;
  const char *expected;
  int bad;
};

static void *reader(void *arg) {
  struct worker *w = arg;
  for (int i = 0; i < 40; i++) {
    char *out = NULL;
    if (gpv_query(w->base, "games where white = \"Alpha, A\"", "{\"seed\":7}", NULL, &out) != GPV_OK ||
        strcmp(out, w->expected) != 0)
      w->bad++;
    gpv_free_string(out);
  }
  return NULL;
}

int main(int argc, char **argv) {
  if (argc != 2) {
    fprintf(stderr, "usage: abi_test WORKDIR\n");
    return 2;
  }
  char dir[512], second[512], pkg[512], unpacked[512], backup[512];
  snprintf(dir, sizeof dir, "%s/base", argv[1]);
  snprintf(pkg, sizeof pkg, "%s/base.gpvpkg", argv[1]);
  snprintf(unpacked, sizeof unpacked, "%s/unpacked", argv[1]);
  snprintf(backup, sizeof backup, "%s/backup", argv[1]);
  snprintf(second, sizeof second, "%s", dir);

  /* Versions. */
  /* A library may be newer than the header: same major, minor not lower. */
  CHECK(gpv_abi_version() >> 16 == GPV_ABI_VERSION_MAJOR &&
        (gpv_abi_version() & 0xffff) >= GPV_ABI_VERSION_MINOR, "ABI version of the header");
  CHECK(gpv_format_version() != 0, "format version");
  CHECK(strlen(gpv_library_version()) > 0, "library version");
  printf("library %s, ABI %u.%u, format %u.%u\n", gpv_library_version(),
         gpv_abi_version() >> 16, gpv_abi_version() & 0xffff,
         gpv_format_version() >> 16, gpv_format_version() & 0xffff);

  /* Null arguments and bad handles: codes, never a crash. */
  EXPECT(gpv_create(NULL), GPV_NULL);
  CHECK(gpv_last_error() != NULL, "message for a null argument");
  EXPECT(gpv_open(dir, GPV_OPEN_READ, NULL), GPV_NULL);
  EXPECT(gpv_stat(NULL, NULL), GPV_NULL);
  EXPECT(gpv_language(NULL), GPV_NULL);
  EXPECT(gpv_content(NULL, NULL), GPV_NULL);
  gpv_close(NULL);
  gpv_free_string(NULL);

  /* Create, open as writer, import. */
  EXPECT(gpv_create(dir), GPV_OK);
  gpv_base *w = NULL;
  EXPECT(gpv_open(dir, GPV_OPEN_WRITE, &w), GPV_OK);
  gpv_base *w2 = NULL;
  EXPECT(gpv_open(second, GPV_OPEN_WRITE, &w2), GPV_LOCKED); /* one writer per process */
  CHECK(w2 == NULL, "no handle on failure");

  char *out = NULL;
  EXPECT(gpv_import(w, (const uint8_t *)PGN, sizeof PGN - 1, "{\"origin\":\"abi.pgn\"}", &out),
         GPV_OK);
  CHECK(out && strstr(out, "\"generation\""), "import report");
  gpv_free_string(out);
  out = NULL;
  EXPECT(gpv_import(w, (const uint8_t *)"x", 1, "{\"bogus\":1}", &out), GPV_INVALID);
  CHECK(out == NULL, "no output on failure");

  uint64_t gen = 0;
  EXPECT(gpv_generation(w, &gen), GPV_OK);
  CHECK(gen > 0, "generation after import");

  /* A reader beside the writer. */
  gpv_base *r = NULL;
  EXPECT(gpv_open(dir, GPV_OPEN_READ, &r), GPV_OK);
  EXPECT(gpv_import(r, (const uint8_t *)PGN, sizeof PGN - 1, NULL, &out), GPV_INVALID);

  /* Paged query: follow the cursor to the end. */
  int rows = 0, pages = 0;
  char cursor[256] = {0};
  for (;;) {
    char opts[400];
    if (cursor[0])
      snprintf(opts, sizeof opts, "{\"after\":\"%s\"}", cursor);
    else
      snprintf(opts, sizeof opts, "{}");
    EXPECT(gpv_query(r, "games limit 1", opts, NULL, &out), GPV_OK);
    if (!out) break;
    rows += count(out, "\"version\":");
    pages++;
    int more = json_string(out, "next", cursor, sizeof cursor);
    gpv_free_string(out);
    out = NULL;
    if (!more || pages > 10) break;
  }
  CHECK(rows == 4, "four games through the pages");

  /* Certificate of an empty answer. */
  EXPECT(gpv_query(r, "games where white = \"Nobody, Z.\"", NULL, NULL, &out), GPV_OK);
  CHECK(out && strstr(out, "\"empty\":true"), "empty answer certified");
  gpv_free_string(out);

  /* Errors of queries. */
  out = NULL;
  EXPECT(gpv_query(r, "games where (", NULL, NULL, &out), GPV_SYNTAX);
  CHECK(gpv_last_error() && strlen(gpv_last_error()) > 0, "syntax message");
  EXPECT(gpv_query(r, "games", "{\"after\":\"nonsense\"}", NULL, &out), GPV_CURSOR);
  EXPECT(gpv_query(r, "games", "not json", NULL, &out), GPV_INVALID);

  /* Cancellation. */
  gpv_cancel *c = gpv_cancel_new();
  CHECK(c != NULL, "cancel flag");
  gpv_cancel_set(c);
  EXPECT(gpv_query(r, "games", NULL, c, &out), GPV_CANCELLED);
  gpv_cancel_reset(c);
  EXPECT(gpv_query(r, "games", NULL, c, &out), GPV_OK);
  gpv_free_string(out);
  gpv_cancel_free(c);

  /* Reading a game. */
  EXPECT(gpv_query(r, "games where black = \"Beta, B\"", NULL, NULL, &out), GPV_OK);
  char *v = out ? strstr(out, "\"version\":") : NULL;
  uint64_t version = v ? strtoull(v + 10, NULL, 10) : 0;
  gpv_free_string(out);
  uint8_t *bytes = NULL;
  size_t len = 0;
  EXPECT(gpv_game(r, version, &bytes, &len), GPV_OK);
  CHECK(bytes && len > 0 && memmem(bytes, len, "Qxf7#", 5) != NULL, "game bytes");
  gpv_free_bytes(bytes, len);
  EXPECT(gpv_game(r, 999999, &bytes, &len), GPV_NOT_FOUND);

  /* Concurrent reads on one handle (fixed seed: the certificate's
   * sample is otherwise drawn anew at each call). */
  char *expected = NULL;
  EXPECT(gpv_query(r, "games where white = \"Alpha, A\"", "{\"seed\":7}", NULL, &expected), GPV_OK);
  pthread_t t[8];
  struct worker ws[8];
  for (int i = 0; i < 8; i++) {
    ws[i] = (struct worker){r, expected, 0};
    pthread_create(&t[i], NULL, reader, &ws[i]);
  }
  for (int i = 0; i < 8; i++) {
    pthread_join(t[i], NULL);
    CHECK(ws[i].bad == 0, "concurrent query");
  }
  gpv_free_string(expected);

  /* Curation: create a player, then a stale write. */
  EXPECT(gpv_generation(w, &gen), GPV_OK);
  EXPECT(gpv_curate(w, gen, "{\"CreatePlayer\":{\"player\":0}}", "op-1", "ABI test", &out),
         GPV_OK);
  char *p = out ? strstr(out, "\"player\":") : NULL;
  unsigned long long player = p ? strtoull(p + 9, NULL, 10) : 0;
  CHECK(p != NULL, "player created");
  gpv_free_string(out);
  char op[256];
  snprintf(op, sizeof op,
           "{\"AddAlias\":{\"player\":%llu,\"alias\":{\"name\":\"Alpha, A\","
           "\"kind\":\"Primary\",\"source\":\"test\"}}}",
           player);
  EXPECT(gpv_curate(w, gen, op, "op-1", NULL, &out), GPV_STALE); /* gen is old */
  EXPECT(gpv_generation(w, &gen), GPV_OK);
  EXPECT(gpv_curate(w, gen, op, "op-1", NULL, &out), GPV_OK);
  gpv_free_string(out);
  EXPECT(gpv_curate(r, gen, op, "op-1", NULL, &out), GPV_INVALID); /* reader */

  /* fork(): the child cannot use the handles, the parent keeps its lock. */
  fflush(NULL);
  pid_t child = fork();
  if (child == 0) {
    uint64_t g = 0;
    int code = gpv_generation(w, &g) == GPV_FORKED ? 0 : 1;
    gpv_close(w);
    gpv_close(r);
    _exit(code);
  }
  int status = 0;
  waitpid(child, &status, 0);
  CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0, "GPV_FORKED in the child");
  EXPECT(gpv_generation(w, &gen), GPV_OK);
  EXPECT(gpv_curate(w, gen, "{\"CreateEvent\":{\"event\":0}}", "op-1", NULL, &out), GPV_OK);
  gpv_free_string(out);

  /* Discovery. */
  EXPECT(gpv_language(&out), GPV_OK);
  CHECK(out && strstr(out, "\"grammar\"") && strstr(out, "\"examples\""), "language described");
  gpv_free_string(out);
  EXPECT(gpv_content(r, &out), GPV_OK);
  CHECK(out && strstr(out, "\"games\"") && strstr(out, "\"fields\""), "content described");
  gpv_free_string(out);

  /* Administration. */
  EXPECT(gpv_stat(r, &out), GPV_OK);
  gpv_free_string(out);
  EXPECT(gpv_verify(w, &out), GPV_OK);
  CHECK(out && strstr(out, "\"problems\":[]"), "verify finds no problem");
  gpv_free_string(out);
  EXPECT(gpv_backup(w, backup, &out), GPV_OK);
  gpv_free_string(out);

  /* Package, unpack, same answer. */
  EXPECT(gpv_package(w, pkg, NULL, &out), GPV_OK);
  gpv_free_string(out);
  EXPECT(gpv_unpack(pkg, unpacked), GPV_OK);
  gpv_base *u = NULL;
  EXPECT(gpv_open(pkg, GPV_OPEN_READ, &u), GPV_OK);
  EXPECT(gpv_query(u, "count games", NULL, NULL, &out), GPV_OK);
  CHECK(out && strstr(out, "\"count\":4"), "package answers");
  gpv_free_string(out);
  gpv_close(u);

  gpv_close(r);
  gpv_close(w);
  /* The writer slot is free again. */
  EXPECT(gpv_open(dir, GPV_OPEN_WRITE, &w), GPV_OK);
  gpv_close(w);

  if (failures) {
    fprintf(stderr, "%d failure(s)\n", failures);
    return 1;
  }
  printf("OK: C ABI\n");
  return 0;
}
