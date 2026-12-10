#include <exr/pdf.h>
#include <stdio.h>

int main(int argc, char **argv) {
    exr_fixed_document *doc = NULL;
    exr_error error = {0};
    size_t pages = 0;
    if (argc != 2) { fputs("usage: pages file.pdf\n", stderr); return 2; }
    if (exr_fixed_open(argv[1], NULL, &doc, &error) != EXR_OK) {
        fprintf(stderr, "%s\n", error.message);
        return 1;
    }
    exr_fixed_pages(doc, &pages);
    printf("%zu pages\n", pages);
    exr_fixed_free(doc);
    return 0;
}
