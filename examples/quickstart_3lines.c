/* SPDX-License-Identifier: MIT */
#include <exreader.h>
#include <stdio.h>

static int example_main(int argc, char **argv) {
  exr_fixed_document *doc = NULL;
  exr_error error = {0};
  size_t count = 0;
  if (argc != 2) {
    fprintf(stderr, "Usage: quickstart book.pdf\n");
    return 2;
  }
  if (exr_fixed_open(argv[1], NULL, &doc, &error) != EXR_OK) { fprintf(stderr, "%s\n", error.message); return 1; }
  exr_fixed_pages(doc, &count);
  exr_fixed_free(doc);
  printf("%zu pages\n", count);
  return 0;
}

#include "entry.h"
