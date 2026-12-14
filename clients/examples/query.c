/* Direct HTTP use of GP-V from C with libcurl (SDK13).
 * cc query.c -lcurl -o query && GPV_URL=... GPV_TOKEN=... ./query 'count games'
 * The answer is printed as received (JSON; identifiers are decimal strings). */
#include <curl/curl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, char **argv) {
  const char *url = getenv("GPV_URL"), *token = getenv("GPV_TOKEN");
  if (!url || !token || argc != 2) {
    fprintf(stderr, "usage: GPV_URL=... GPV_TOKEN=... query 'VQL'\n");
    return 2;
  }
  CURL *c = curl_easy_init();
  if (!c) return 1;
  char endpoint[1024], auth[1024];
  snprintf(endpoint, sizeof endpoint, "%s/v1/query", url);
  snprintf(auth, sizeof auth, "Authorization: Bearer %s", token);
  /* The VQL text as a JSON string: escape quotes and backslashes. */
  size_t n = strlen(argv[1]);
  char *body = malloc(2 * n + 16), *p = body;
  if (!body) return 1;
  p += sprintf(p, "{\"query\":\"");
  for (size_t i = 0; i < n; i++) {
    if (argv[1][i] == '"' || argv[1][i] == '\\') *p++ = '\\';
    *p++ = argv[1][i];
  }
  strcpy(p, "\"}");
  struct curl_slist *h = curl_slist_append(NULL, auth);
  h = curl_slist_append(h, "Content-Type: application/json");
  curl_easy_setopt(c, CURLOPT_URL, endpoint);
  curl_easy_setopt(c, CURLOPT_HTTPHEADER, h);
  curl_easy_setopt(c, CURLOPT_POSTFIELDS, body);
  curl_easy_setopt(c, CURLOPT_TIMEOUT, 150L);
  CURLcode rc = curl_easy_perform(c);
  long status = 0;
  curl_easy_getinfo(c, CURLINFO_RESPONSE_CODE, &status);
  curl_slist_free_all(h);
  curl_easy_cleanup(c);
  free(body);
  if (rc != CURLE_OK) {
    fprintf(stderr, "\ntransport: %s\n", curl_easy_strerror(rc));
    return 1;
  }
  putchar('\n');
  return status == 200 ? 0 : 1;
}
