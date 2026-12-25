/* SPDX-License-Identifier: MIT */
#include <exreader.h>
#include <stdio.h>
#include <string.h>

int main(void) {
    const char sample[] = "Hello, EXReader";
    exr_document *book = NULL;
    exr_error error = {0};
    size_t size = 0;
    if (exr_abi_version() != EXR_ABI_VERSION || strcmp(exr_version(), EXR_VERSION))
        return 1;
    if (exr_document_open_memory(EXR_TXT, sample, sizeof(sample)-1, &book, &error) != EXR_OK) {
        fprintf(stderr, "%s\n", error.message);
        return 2;
    }
    const char *text = exr_document_text(book, &size);
    int valid = text && size == sizeof(sample)-1 && !memcmp(text, sample, size);
    exr_document_free(book);
    printf("C reader %s ABI %u\n", exr_version(), (unsigned)exr_abi_version());
    return valid ? 0 : 3;
}
