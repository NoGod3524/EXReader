/* SPDX-License-Identifier: MIT */
#ifndef TEXT_INDEX_LAB_H
#define TEXT_INDEX_LAB_H
#include <exr/textindex.h>
#include <sqlite3.h>

/* Owned by the host from a previously confirmed full import, in rowid order. */
typedef struct { sqlite3_int64 rowid; exr_text_part value; } saved_row;
typedef struct { const char *source; const saved_row *rows; size_t count; } lab_snapshot;

sqlite3 *lab_db(exr_text_index *index);
/* Controlled host only: it guarantees complete events and unchanged positions.
   Each slot names one existing row in a trusted, immutable prior import.
   Nonempty patches require exactly count parts followed by EOF. No deletion.
   An empty notice needs no proof. A supplied proof is checked even for a no-op. */
exr_status lab_patch(exr_text_index *index,const char *source,const lab_snapshot *base,
                     const size_t *slots,size_t count,exr_text_part_fn provider,void *context,
                     const exr_control *control,exr_error *error);
#endif
