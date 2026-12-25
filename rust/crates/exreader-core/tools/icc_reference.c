/* SPDX-License-Identifier: MIT */
/* Standalone test oracle. Build with the LittleCMS 2.19 headers and library. */
#include <lcms2.h>
#include <limits.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>

#if LCMS_VERSION != 2190
#error "The external ICC reference requires LittleCMS 2.19 headers"
#endif

static int write_sample(FILE *table, cmsHTRANSFORM transform,
                        unsigned intent, const double inks[4], int first) {
    double rgb[3];
    int value[3];
    cmsDoTransform(transform, inks, rgb, 1);
    for (int channel = 0; channel < 3; ++channel) {
        /* Preserve signed out-of-gamut results. The Rust reader clips them. */
        double sample = round(255.0 * rgb[channel]);
        if (!isfinite(sample) || sample < INT_MIN || sample > INT_MAX)
            return 0;
        value[channel] = (int)sample;
    }
    return fprintf(table, "%s%u %d %d %d", first ? "" : "\n", intent,
                   value[0], value[1], value[2]) > 0;
}

static int write_intent(FILE *table, cmsContext context, cmsHPROFILE input,
                        cmsHPROFILE srgb, unsigned intent) {
    cmsUInt32Number flags = cmsFLAGS_NOCACHE | cmsFLAGS_NOOPTIMIZE;
    if (intent == INTENT_RELATIVE_COLORIMETRIC)
        flags |= cmsFLAGS_BLACKPOINTCOMPENSATION;
    cmsHTRANSFORM transform = cmsCreateTransformTHR(
        context, input, TYPE_CMYK_DBL, srgb, TYPE_RGB_DBL, intent, flags);
    if (!transform)
        return 0;

    const double red[4] = {0.0, 100.0, 100.0, 0.0};
    int ok = write_sample(table, transform, intent, red, intent == INTENT_PERCEPTUAL);
    /* TYPE_CMYK_DBL uses percentages. Cyan varies fastest, black slowest. */
    for (int k = 0; ok && k <= 8; ++k)
        for (int y = 0; ok && y <= 8; ++y)
            for (int m = 0; ok && m <= 8; ++m)
                for (int c = 0; ok && c <= 8; ++c) {
                    const double grid[4] = {12.5 * c, 12.5 * m, 12.5 * y, 12.5 * k};
                    ok = write_sample(table, transform, intent, grid, 0);
                }

    cmsDeleteTransform(transform);
    return ok;
}

int main(int argc, char **argv) {
    static const unsigned intents[] = {
        INTENT_PERCEPTUAL, INTENT_RELATIVE_COLORIMETRIC,
        INTENT_SATURATION, INTENT_ABSOLUTE_COLORIMETRIC
    };
    if (argc != 3) {
        fputs("Usage: icc_reference INPUT.icc NEW_TABLE.txt\n", stderr);
        return 2;
    }
    if (cmsGetEncodedCMMversion() != LCMS_VERSION) {
        fputs("The loaded LittleCMS library must be version 2.19\n", stderr);
        return EXIT_FAILURE;
    }
    cmsContext context = cmsCreateContext(NULL, NULL);
    if (!context) {
        fputs("Cannot create LittleCMS context\n", stderr);
        return EXIT_FAILURE;
    }
    cmsHPROFILE input = cmsOpenProfileFromFileTHR(context, argv[1], "r");
    cmsHPROFILE srgb = cmsCreate_sRGBProfileTHR(context);
    int ok = 0;
    if (!input || cmsGetColorSpace(input) != cmsSigCmykData || !srgb) {
        fputs("Expected a readable CMYK profile and an sRGB destination\n", stderr);
    } else {
        FILE *table = fopen(argv[2], "wx");
        if (!table) {
            perror("Cannot create reference table");
        } else {
            ok = 1;
            for (size_t i = 0; ok && i < sizeof(intents) / sizeof(intents[0]); ++i)
                ok = write_intent(table, context, input, srgb, intents[i]);
            if (fclose(table) != 0)
                ok = 0;
            if (!ok)
                fputs("Incomplete reference table. Discard the output.\n", stderr);
        }
    }
    if (srgb)
        cmsCloseProfile(srgb);
    if (input)
        cmsCloseProfile(input);
    cmsDeleteContext(context);
    return ok ? EXIT_SUCCESS : EXIT_FAILURE;
}
