/* SPDX-License-Identifier: MIT */
#ifndef EXR_OPDS_URL_PATH_H
#define EXR_OPDS_URL_PATH_H
#include <string.h>

/* Remove RFC 3986 dot segments in place, retaining any query and fragment. */
static void opds_remove_dots(char *path) {
  size_t end = strcspn(path, "?#"), read = 0, used = 0;
  while (read < end) {
    size_t left = end - read;
    char *in = path + read;
    if (left >= 3 && !memcmp(in, "../", 3)) { read += 3; continue; }
    if (left >= 2 && !memcmp(in, "./", 2)) { read += 2; continue; }
    if ((left == 1 && in[0] == '.') || (left == 2 && !memcmp(in, "..", 2))) break;
    if (left >= 2 && !memcmp(in, "/.", 2) && (left == 2 || in[2] == '/')) {
      read += 2;
      if (read == end) path[used++] = '/';
      continue;
    }
    if (left >= 3 && !memcmp(in, "/..", 3) && (left == 3 || in[3] == '/')) {
      while (used && path[used - 1] != '/') used--;
      if (used) used--;
      read += 3;
      if (read == end) path[used++] = '/';
      continue;
    }
    size_t start = read++;
    while (read < end && path[read] != '/') read++;
    memmove(path + used, path + start, read - start);
    used += read - start;
  }
  memmove(path + used, path + end, strlen(path + end) + 1);
}
#endif
