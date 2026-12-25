// SPDX-License-Identifier: MIT
// Black-box consumer of the unchanged public headers: DOCX notes, tables and
// images, and the extended publication openers with ordinary unprotected books.
// Usage: sdk_extended <tests/fixtures> <writable directory>
#include <exreader.h>
#include <exr/edit.h>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <functional>
#include <iterator>
#include <string>
#include <vector>
static exr_error err{};
static int checks;
#define CHECK(test) do { ++checks; if (!(test)) { std::fprintf(stderr,"sdk_extended.cpp:%d %s (%d %s)\n",__LINE__,#test,err.code,err.message); std::exit(1); } } while(0)
#define OK(expr) CHECK((expr)==EXR_OK)
static std::string bytes(const std::filesystem::path &path) {
    std::ifstream f(path,std::ios::binary);
    CHECK(f.good());
    return {std::istreambuf_iterator<char>(f),std::istreambuf_iterator<char>()};
}
static bool has(const std::string &text,const std::string &part) { return text.find(part)!=std::string::npos; }
static size_t occurrences(const std::string &text,const std::string &part) {
    size_t n=0;
    for (size_t at=text.find(part);at!=std::string::npos;at=text.find(part,at+part.size())) ++n;
    return n;
}

// ---- Editable DOCX -------------------------------------------------------

static exr_edit_doc *read_docx(const std::string &data) {
    // The model owns deep copies: destroy the input before the first query.
    std::string input=data;
    exr_edit_doc *doc=nullptr;
    OK(exr_edit_docx_read(input.data(),input.size(),nullptr,&doc,&err));
    CHECK(doc);
    std::memset(&input[0],0xa5,input.size());
    return doc;
}
static std::string write_docx(const exr_edit_doc *doc) {
    void *data=nullptr;
    size_t size=0;
    OK(exr_edit_docx_write(doc,&data,&size,&err));
    CHECK(data && size);
    std::string result(static_cast<char*>(data),size);
    exr_free(data);
    return result;
}
static exr_edit_doc *reopen(const exr_edit_doc *doc) { return read_docx(write_docx(doc)); }
static std::string text_of(const exr_edit_run &r) { return r.text_size?std::string(r.text,r.text_size):std::string(); }
static std::string body_text(const exr_edit_block *b) {
    std::string s;
    CHECK(b);
    for (size_t i=0;i<b->run_count;++i) if (b->runs[i].kind==EXR_EDIT_TEXT) s+=text_of(b->runs[i]);
    return s;
}
static std::string blob(const void *data,size_t size) {
    return std::to_string(size)+":"+(size?std::string(static_cast<const char*>(data),size):std::string())+";";
}
static void describe(const exr_edit_block *b,std::string &s) {
    s+="block "+std::to_string(b->id)+"/"+std::to_string(b->section_id)+"/"+std::to_string(b->kind)+blob(b->opaque_xml,b->opaque_size);
    for (size_t i=0;i<b->run_count;++i) {
        const auto &r=b->runs[i];
        s+="run "+std::to_string(r.id)+"/"+std::to_string(r.kind)+blob(r.text,r.text_size)+blob(r.opaque_xml,r.opaque_size);
        s+=std::to_string(r.props.present)+"/"+std::to_string(r.props.bold)+"/"+std::to_string(r.props.size_half_points)+";";
    }
    if (const auto *m=b->image) s+="image "+std::to_string(m->width_emu)+"x"+std::to_string(m->height_emu)+"/"+
        std::to_string(m->format)+"/"+std::to_string(m->anchor_run_id)+blob(m->data,m->size);
    if (const auto *t=b->table) {
        s+="table "+std::to_string(t->width_twips)+"/"+std::to_string(t->borders)+"/"+std::to_string(t->column_count);
        for (size_t c=0;t->column_widths && c<t->column_count;++c) s+=","+std::to_string(t->column_widths[c]);
        for (size_t r=0;r<t->row_count;++r) {
            s+="row "+std::to_string(t->rows[r].id);
            for (size_t c=0;c<t->rows[r].cell_count;++c) {
                const auto &cell=t->rows[r].cells[c];
                s+="cell "+std::to_string(cell.id)+"/"+std::to_string(cell.unsupported);
                for (size_t k=0;k<cell.block_count;++k) describe(cell.blocks+k,s);
            }
        }
    }
}
// Complete observable model, including stable IDs and original XML.
static std::string state(const exr_edit_doc *doc) {
    std::string s;
    for (size_t i=0;i<exr_edit_block_count(doc);++i) describe(exr_edit_block_at(doc,i),s);
    return s;
}
// Model content without IDs or template XML, comparable across documents.
static std::vector<std::string> texts(const exr_edit_doc *doc) {
    std::vector<std::string> result;
    std::function<void(const exr_edit_block*)> visit=[&](const exr_edit_block *b) {
        if (b->kind==EXR_EDIT_PARAGRAPH) result.push_back(body_text(b));
        if (b->table) for (size_t r=0;r<b->table->row_count;++r) for (size_t c=0;c<b->table->rows[r].cell_count;++c)
            for (size_t k=0;k<b->table->rows[r].cells[c].block_count;++k) visit(b->table->rows[r].cells[c].blocks+k);
    };
    for (size_t i=0;i<exr_edit_block_count(doc);++i) visit(exr_edit_block_at(doc,i));
    return result;
}
static const exr_edit_part *part(const exr_edit_doc *doc,const std::string &name) {
    size_t n=0;
    const auto *parts=exr_edit_parts(doc,&n);
    for (size_t i=0;i<n;++i) if (name==parts[i].name) return parts+i;
    return nullptr;
}
static std::string part_text(const exr_edit_doc *doc,const std::string &name) {
    const auto *p=part(doc,name);
    CHECK(p);
    return {static_cast<const char*>(p->data),p->size};
}
static std::vector<const exr_edit_block*> of_kind(const exr_edit_doc *doc,exr_edit_block_kind kind) {
    std::vector<const exr_edit_block*> result;
    for (size_t i=0;i<exr_edit_block_count(doc);++i)
        if (exr_edit_block_at(doc,i)->kind==kind) result.push_back(exr_edit_block_at(doc,i));
    return result;
}
static exr_edit_run text_run(const std::string &s) {
    exr_edit_run r{};
    r.text=s.data();
    r.text_size=s.size();
    return r;
}
// A rejected command outside a transaction must leave the model and history alone.
#define REJECT(doc,expr,code) do { const auto before_=state(doc); CHECK((expr)==(code)); CHECK(state(doc)==before_); } while(0)
// Undo and redo restore the exact earlier and later models, including IDs.
static void history(exr_edit_doc *doc,const std::string &before) {
    const auto after=state(doc);
    CHECK(after!=before);
    OK(exr_edit_undo(doc));
    CHECK(state(doc)==before);
    OK(exr_edit_redo(doc));
    CHECK(state(doc)==after);
}

static void reading(const std::string &dir) {
    const auto data=bytes(dir+"/plain.docx");
    auto *doc=read_docx(data);
    CHECK(exr_edit_block_count(doc)==3);
    for (size_t i=0;i<3;++i) {
        const auto *b=exr_edit_block_at(doc,i);
        CHECK(b->kind==EXR_EDIT_PARAGRAPH && b->id && b==exr_edit_find_block(doc,b->id));
        CHECK(body_text(b)=="Original plain paragraph "+std::to_string(i+1)+u8": alpha 中文 beta.");
    }
    // Memory and path readers agree, and an unedited save keeps every OPC part.
    exr_edit_doc *file=nullptr;
    OK(exr_edit_docx_open((dir+"/plain.docx").c_str(),nullptr,&file,&err));
    CHECK(texts(file)==texts(doc));
    auto *saved=reopen(doc);
    size_t n=0,m=0;
    const auto *parts=exr_edit_parts(doc,&n);
    CHECK(exr_edit_parts(saved,&m) && n==m && n>=5);
    for (size_t i=0;i<n;++i) CHECK(part_text(saved,parts[i].name)==part_text(doc,parts[i].name));
    CHECK(exr_edit_undo(doc)==EXR_ARGUMENT); // a decoded document has no history
    exr_edit_doc_free(saved);
    exr_edit_doc_free(file);

    auto *sentinel=doc;
    const std::string garbage="This is not an OPC package.";
    const struct { const void *data; size_t size; exr_status status; } bad[]={
        {nullptr,0,EXR_ARGUMENT},{nullptr,10,EXR_ARGUMENT},{data.data(),0,EXR_ARGUMENT},
        {garbage.data(),garbage.size(),EXR_FORMAT},{data.data(),data.size()/2,EXR_FORMAT}};
    for (const auto &input:bad) {
        exr_edit_doc *out=sentinel;
        err={};
        CHECK(exr_edit_docx_read(input.data,input.size,nullptr,&out,&err)==input.status);
        CHECK(!out && err.code==input.status && *err.message);
        out=sentinel;
        CHECK(exr_edit_docx_read(input.data,input.size,nullptr,&out,nullptr)==input.status && !out);
    }
    CHECK(exr_edit_docx_read(data.data(),data.size(),nullptr,nullptr,&err)==EXR_ARGUMENT);
    exr_edit_doc_free(doc);

    // Explicit options are honoured: depth zero disables undo.
    exr_edit_options options{0};
    OK(exr_edit_docx_read(data.data(),data.size(),&options,&doc,&err));
    CHECK(err.code==EXR_OK);
    OK(exr_edit_set_run_text(doc,exr_edit_block_at(doc,0)->id,0,"edited",6));
    CHECK(exr_edit_undo(doc)==EXR_ARGUMENT && body_text(exr_edit_block_at(doc,0))=="edited");
    exr_edit_doc_free(doc);
}

static void inserted_runs(const std::string &dir) {
    auto *doc=read_docx(bytes(dir+"/table.docx"));
    auto *other=read_docx(bytes(dir+"/plain.docx"));
    const auto pid=exr_edit_block_at(doc,0)->id;
    const auto tid=of_kind(doc,EXR_EDIT_TABLE).at(0)->id;
    const auto old_run=exr_edit_block_at(doc,0)->runs[0].id;
    const auto old_text=body_text(exr_edit_block_at(doc,0));
    const auto original=state(doc);
    // The transaction handle is mandatory, and must belong to this document.
    REJECT(doc,exr_edit_insert_run(doc,nullptr,pid,0,"x",1,nullptr),EXR_ARGUMENT);
    auto *foreign=exr_edit_begin(other);
    CHECK(foreign);
    REJECT(doc,exr_edit_insert_run(doc,foreign,pid,0,"x",1,nullptr),EXR_ARGUMENT);
    OK(exr_edit_rollback(foreign));

    exr_edit_run_props props{};
    props.present=EXR_EDIT_BOLD|EXR_EDIT_SIZE|EXR_EDIT_COLOR;
    props.bold=1;
    props.size_half_points=36;
    props.color_rgb=0x12ab34;
    auto *tx=exr_edit_begin(doc);
    CHECK(tx);
    const std::string lead=u8"前 & <";
    OK(exr_edit_insert_run(doc,tx,pid,0,lead.data(),lead.size(),&props));
    // Append, reading the text from a view that this very command replaces.
    const auto *view=exr_edit_find_block(doc,pid);
    CHECK(view->run_count==2);
    OK(exr_edit_insert_run(doc,tx,pid,2,view->runs[1].text,8,nullptr));
    OK(exr_edit_insert_run(doc,tx,pid,1,"mid",3,nullptr));
    const auto cell=exr_edit_table_cell_paragraph(doc,tid,1,1,0)->id;
    OK(exr_edit_insert_run(doc,tx,cell,1,"+cell",5,nullptr));
    OK(exr_edit_commit(tx));
    const auto verify=[&](const exr_edit_doc *d) {
        const auto *p=exr_edit_block_at(d,0);
        CHECK(p->run_count==4);
        CHECK(text_of(p->runs[0])==lead && text_of(p->runs[1])=="mid");
        CHECK(text_of(p->runs[2])==old_text && text_of(p->runs[3])=="Original");
        CHECK(p->runs[0].props.present==props.present && p->runs[0].props.bold==1);
        CHECK(p->runs[0].props.size_half_points==36 && p->runs[0].props.color_rgb==0x12ab34);
        CHECK(!p->runs[1].props.present && !p->runs[3].props.present);
        CHECK(p->runs[2].props.size_half_points==24);
        const auto table=of_kind(d,EXR_EDIT_TABLE).at(0)->id;
        CHECK(body_text(exr_edit_table_cell_paragraph(d,table,1,1,0))=="Original cell 2,2.+cell");
        CHECK(body_text(exr_edit_table_cell_paragraph(d,table,1,2,0))=="Original cell 2,3.");
    };
    verify(doc);
    const auto *p=exr_edit_find_block(doc,pid);
    CHECK(p->runs[2].id==old_run);
    for (size_t i=0;i<4;++i) for (size_t j=0;j<i;++j) CHECK(p->runs[i].id && p->runs[i].id!=p->runs[j].id);
    history(doc,original); // one undo entry for the whole transaction
    auto *saved=reopen(doc);
    verify(saved);
    exr_edit_doc_free(saved);

    const auto edited=state(doc);
    const std::string invalid="\xe4\xb8";
    exr_edit_run_props wrong{};
    wrong.present=EXR_EDIT_BOLD;
    wrong.bold=2;
    const std::function<exr_status(exr_edit_tx*)> bad[]={
        [&](exr_edit_tx *t){return exr_edit_insert_run(doc,t,pid,6,"x",1,nullptr);}, // five runs here
        [&](exr_edit_tx *t){return exr_edit_insert_run(doc,t,pid,0,"",0,nullptr);},
        [&](exr_edit_tx *t){return exr_edit_insert_run(doc,t,pid,0,nullptr,1,nullptr);},
        [&](exr_edit_tx *t){return exr_edit_insert_run(doc,t,pid,0,invalid.data(),2,nullptr);},
        [&](exr_edit_tx *t){return exr_edit_insert_run(doc,t,pid,0,"x",1,&wrong);},
        [&](exr_edit_tx *t){return exr_edit_insert_run(doc,t,UINT64_MAX,0,"x",1,nullptr);}};
    for (const auto &command:bad) {
        tx=exr_edit_begin(doc);
        OK(exr_edit_insert_run(doc,tx,pid,0,"kept only on success",20,nullptr));
        CHECK(command(tx)==EXR_ARGUMENT);
        // The first failure latches, and commit rolls the entire group back.
        CHECK(exr_edit_insert_run(doc,tx,pid,0,"x",1,nullptr)==EXR_ARGUMENT);
        CHECK(exr_edit_commit(tx)==EXR_ARGUMENT);
        CHECK(state(doc)==edited);
    }
    tx=exr_edit_begin(doc);
    CHECK(exr_edit_insert_run(doc,tx,tid,0,"x",1,nullptr)==EXR_UNSUPPORTED);
    OK(exr_edit_rollback(tx));
    CHECK(state(doc)==edited);
    exr_edit_doc_free(other);
    exr_edit_doc_free(doc);
}

struct Note { exr_edit_id id,paragraph; size_t run; std::string text; };
static bool operator==(const Note &a,const Note &b) {
    return a.id==b.id && a.paragraph==b.paragraph && a.run==b.run && a.text==b.text;
}
static std::vector<Note> notes(const exr_edit_doc *doc) {
    std::vector<Note> result;
    for (size_t i=0;i<exr_edit_footnote_count(doc);++i) {
        exr_edit_footnote n{};
        OK(exr_edit_footnote_at(doc,i,&n));
        CHECK(n.number==i+1 && n.id && n.paragraph_id);
        const auto *p=exr_edit_find_block(doc,n.paragraph_id);
        CHECK(p && n.run_index<p->run_count);
        const auto &r=p->runs[n.run_index];
        CHECK(r.id==n.id && r.kind==EXR_EDIT_FOOTNOTE && text_of(r)==std::string(n.text,n.text_size));
        result.push_back({n.id,n.paragraph_id,n.run_index,{n.text,n.text_size}});
    }
    exr_edit_footnote n;
    std::memset(&n,0xff,sizeof(n));
    CHECK(exr_edit_footnote_at(doc,result.size(),&n)==EXR_ARGUMENT);
    CHECK(!n.id && !n.paragraph_id && !n.run_index && !n.number && !n.text && !n.text_size);
    return result;
}
static std::vector<std::string> note_texts(const exr_edit_doc *doc) {
    std::vector<std::string> result;
    for (const auto &n:notes(doc)) result.push_back(n.text);
    return result;
}
// Reopen a saved document and check references, note part, link and content type.
static void saved_notes(const exr_edit_doc *doc) {
    auto *saved=reopen(doc);
    CHECK(note_texts(saved)==note_texts(doc) && texts(saved)==texts(doc));
    const auto main=part_text(saved,"word/document.xml");
    const auto n=exr_edit_footnote_count(doc);
    CHECK(occurrences(main,"<w:footnoteReference")==n);
    size_t at=0;
    for (size_t i=1;i<=n;++i) {
        at=main.find("<w:footnoteReference",at);
        CHECK(at!=std::string::npos);
        const auto tag=main.substr(at,main.find('>',at)-at);
        CHECK(has(tag,"w:id=\""+std::to_string(i)+"\""));
        ++at;
    }
    CHECK(part(saved,"word/footnotes.xml"));
    CHECK(occurrences(part_text(saved,"word/_rels/document.xml.rels"),"relationships/footnotes\"")==1);
    CHECK(occurrences(part_text(saved,"[Content_Types].xml"),"/word/footnotes.xml")==1);
    exr_edit_doc_free(saved);
}
static void footnotes(const std::string &dir) {
    CHECK(exr_edit_footnote_count(nullptr)==0);
    auto *doc=read_docx(bytes(dir+"/notes.docx"));
    const auto endnotes=part_text(doc,"word/endnotes.xml");
    const auto first=exr_edit_block_at(doc,0)->id,third=exr_edit_block_at(doc,2)->id;
    const auto left=exr_edit_block_at(doc,0)->runs[0].id;
    const auto content=texts(doc);
    auto list=notes(doc);
    CHECK(list.size()==1 && list[0].paragraph==first && list[0].run==1 && list[0].text=="Original footnote text.");
    const auto imported=list[0].id;
    CHECK(exr_edit_footnote_at(doc,0,nullptr)==EXR_ARGUMENT);

    // Append after an opaque endnote reference.
    auto before=state(doc);
    const std::string special=u8"第二行 & <tag>\nnext\tcell";
    exr_edit_id last=99;
    const auto end=exr_edit_block_at(doc,2)->run_count;
    OK(exr_edit_footnote_insert(doc,third,end,0,special.data(),special.size(),&last));
    list=notes(doc);
    CHECK(list.size()==2 && list[0].id==imported && list[1]==(Note{last,third,end,special}));
    history(doc,before);

    // Split "Original| notes paragraph" and renumber both later notes. The
    // input aliases a view belonging to the paragraph that is being replaced.
    before=state(doc);
    exr_edit_footnote view{};
    OK(exr_edit_footnote_at(doc,0,&view));
    exr_edit_id split=0;
    OK(exr_edit_footnote_insert(doc,first,0,8,view.text,8,&split));
    list=notes(doc);
    CHECK(list.size()==3 && list[0]==(Note{split,first,1,"Original"}));
    CHECK(list[1].id==imported && list[1].run==3 && list[2].id==last);
    const auto *p=exr_edit_find_block(doc,first);
    CHECK(p->run_count==4 && p->runs[0].id==left && text_of(p->runs[0])=="Original");
    CHECK(p->runs[2].id && p->runs[2].id!=left && text_of(p->runs[2])==u8" notes paragraph 1: alpha 中文 beta.");
    CHECK(p->runs[2].props.size_half_points==p->runs[0].props.size_half_points);
    CHECK(texts(doc)==content); // note text is never body text
    history(doc,before);
    saved_notes(doc);

    before=state(doc);
    OK(exr_edit_footnote_set_text(doc,imported,special.data(),special.size()));
    CHECK(note_texts(doc)==(std::vector<std::string>{"Original",special,special}));
    history(doc,before);
    before=state(doc);
    OK(exr_edit_footnote_set_text(doc,last,nullptr,0));
    CHECK(note_texts(doc)==(std::vector<std::string>{"Original",special,""}));
    CHECK(notes(doc)[2].id==last);
    history(doc,before);
    saved_notes(doc);

    // Rejections: scalar boundary, run offsets, IDs, encoding and output slot.
    const auto insert=[&](exr_edit_id paragraph,size_t run,size_t offset,const char *s,size_t n) {
        exr_edit_id id=99;
        const auto result=exr_edit_footnote_insert(doc,paragraph,run,offset,s,n,&id);
        CHECK(id==0);
        return result;
    };
    const auto cjk=text_of(exr_edit_find_block(doc,first)->runs[2]).find(u8"中");
    CHECK(cjk!=std::string::npos);
    REJECT(doc,insert(first,2,cjk+1,"x",1),EXR_ARGUMENT);
    REJECT(doc,insert(first,2,4096,"x",1),EXR_ARGUMENT);
    REJECT(doc,insert(first,1,1,"x",1),EXR_ARGUMENT); // references are atomic
    REJECT(doc,insert(first,4,1,"x",1),EXR_ARGUMENT);
    REJECT(doc,insert(first,5,0,"x",1),EXR_ARGUMENT);
    REJECT(doc,insert(0,0,0,"x",1),EXR_ARGUMENT);
    REJECT(doc,insert(first,0,0,"\xff",1),EXR_ARGUMENT);
    REJECT(doc,insert(first,0,0,nullptr,1),EXR_ARGUMENT);
    REJECT(doc,exr_edit_footnote_insert(doc,first,0,0,"x",1,nullptr),EXR_ARGUMENT);
    REJECT(doc,exr_edit_footnote_set_text(doc,first,"x",1),EXR_ARGUMENT);
    REJECT(doc,exr_edit_footnote_set_text(doc,split,"\xff",1),EXR_ARGUMENT);
    REJECT(doc,exr_edit_footnote_delete(doc,left),EXR_ARGUMENT);
    REJECT(doc,exr_edit_footnote_delete(doc,0),EXR_ARGUMENT);
    exr_edit_id none=99;
    CHECK(exr_edit_footnote_insert(nullptr,first,0,0,"x",1,&none)==EXR_ARGUMENT && !none);
    CHECK(exr_edit_footnote_set_text(nullptr,split,"x",1)==EXR_ARGUMENT);
    CHECK(exr_edit_footnote_delete(nullptr,split)==EXR_ARGUMENT);

    before=state(doc);
    OK(exr_edit_footnote_delete(doc,imported));
    list=notes(doc);
    CHECK(list.size()==2 && list[0].id==split && list[1].id==last);
    CHECK(exr_edit_footnote_delete(doc,imported)==EXR_ARGUMENT);
    history(doc,before);
    // A failed command latches, and commit restores the earlier notes.
    before=state(doc);
    auto *tx=exr_edit_begin(doc);
    CHECK(tx);
    OK(exr_edit_footnote_delete(doc,split));
    CHECK(exr_edit_footnote_set_text(doc,split,"x",1)==EXR_ARGUMENT);
    CHECK(exr_edit_footnote_delete(doc,last)==EXR_ARGUMENT);
    CHECK(exr_edit_commit(tx)==EXR_ARGUMENT && state(doc)==before);
    OK(exr_edit_footnote_delete(doc,split));
    OK(exr_edit_footnote_delete(doc,last));
    CHECK(exr_edit_footnote_count(doc)==0 && texts(doc)==content);
    auto *saved=reopen(doc);
    CHECK(exr_edit_footnote_count(saved)==0 && texts(saved)==content);
    CHECK(!has(part_text(saved,"word/document.xml"),"footnoteReference"));
    CHECK(part_text(saved,"word/endnotes.xml")==endnotes);
    exr_edit_doc_free(saved);
    exr_edit_doc_free(doc);

    // A package without notes gains exactly one part. Cells count in document order.
    doc=read_docx(bytes(dir+"/table.docx"));
    CHECK(!part(doc,"word/footnotes.xml") && notes(doc).empty());
    const auto table=of_kind(doc,EXR_EDIT_TABLE).at(0)->id;
    exr_edit_id later=0,middle=0,top=0;
    OK(exr_edit_footnote_insert(doc,exr_edit_table_cell_paragraph(doc,table,2,0,0)->id,1,0,"row 3",5,&later));
    OK(exr_edit_footnote_insert(doc,exr_edit_table_cell_paragraph(doc,table,0,2,0)->id,0,0,"row 1",5,&middle));
    OK(exr_edit_footnote_insert(doc,exr_edit_block_at(doc,0)->id,1,0,"body",4,&top));
    list=notes(doc);
    CHECK(list.size()==3 && list[0].id==top && list[1].id==middle && list[2].id==later);
    saved_notes(doc);
    before=state(doc);
    OK(exr_edit_delete_table(doc,table));
    CHECK(note_texts(doc)==std::vector<std::string>{"body"});
    history(doc,before);
    exr_edit_doc_free(doc);
}

static void tables(const std::string &dir) {
    auto *doc=read_docx(bytes(dir+"/table.docx"));
    const auto *block=of_kind(doc,EXR_EDIT_TABLE).at(0);
    const auto tid=block->id,pid=exr_edit_block_at(doc,0)->id;
    CHECK(block->table->row_count==3 && block->table->column_count==3);
    CHECK(block->table->width_twips==9000 && block->table->borders==EXR_EDIT_BORDER_NONE);
    const auto cell=[&](const exr_edit_doc *d,size_t r,size_t c) {
        return exr_edit_table_cell_paragraph(d,of_kind(d,EXR_EDIT_TABLE).at(0)->id,r,c,0);
    };

    const std::string plain=u8"中文 & <b> ",heavy="bold";
    exr_edit_run runs[]={text_run(plain),text_run(heavy)};
    runs[0].id=pid; // caller IDs are ignored for replacement text
    runs[1].props.present=EXR_EDIT_BOLD|EXR_EDIT_FONT;
    runs[1].props.bold=1;
    std::memcpy(runs[1].props.font,"Arial",6);
    auto before=state(doc);
    OK(exr_edit_table_set_cell_text(doc,tid,1,2,runs,2));
    const auto verify=[&](const exr_edit_doc *d) {
        const auto *p=cell(d,1,2);
        CHECK(p && p->run_count==2 && text_of(p->runs[0])==plain && text_of(p->runs[1])==heavy);
        CHECK(p->runs[1].props.present==runs[1].props.present && p->runs[1].props.bold==1);
        CHECK(!std::strcmp(p->runs[1].props.font,"Arial"));
        for (size_t r=0;r<3;++r) for (size_t c=0;c<3;++c) if (r!=1 || c!=2)
            CHECK(body_text(cell(d,r,c))=="Original cell "+std::to_string(r+1)+","+std::to_string(c+1)+".");
    };
    verify(doc);
    const auto *replaced=cell(doc,1,2);
    CHECK(replaced->runs[0].id && replaced->runs[1].id && replaced->runs[0].id!=pid && replaced->runs[0].id!=replaced->runs[1].id);
    history(doc,before);
    auto *saved=reopen(doc);
    verify(saved);
    exr_edit_doc_free(saved);

    // Runs may alias a view of the table that is being replaced.
    before=state(doc);
    OK(exr_edit_table_set_cell_text(doc,tid,0,0,cell(doc,1,2)->runs,2));
    CHECK(body_text(cell(doc,0,0))==plain+heavy && body_text(cell(doc,1,2))==plain+heavy);
    CHECK(cell(doc,0,0)->runs[0].id!=cell(doc,1,2)->runs[0].id);
    history(doc,before);
    before=state(doc);
    OK(exr_edit_table_set_cell_text(doc,tid,0,0,nullptr,0));
    CHECK(cell(doc,0,0)->run_count==0);
    history(doc,before);
    saved=reopen(doc);
    CHECK(body_text(cell(saved,0,0)).empty() && body_text(cell(saved,1,2))==plain+heavy);
    exr_edit_doc_free(saved);

    exr_edit_run opaque=text_run("<w:r/>");
    opaque.kind=EXR_EDIT_OPAQUE_RUN;
    REJECT(doc,exr_edit_table_set_cell_text(doc,tid,3,0,runs,1),EXR_ARGUMENT);
    REJECT(doc,exr_edit_table_set_cell_text(doc,tid,0,3,runs,1),EXR_ARGUMENT);
    REJECT(doc,exr_edit_table_set_cell_text(doc,tid,0,0,nullptr,1),EXR_ARGUMENT);
    REJECT(doc,exr_edit_table_set_cell_text(doc,tid,0,0,&opaque,1),EXR_ARGUMENT);
    REJECT(doc,exr_edit_table_set_cell_text(doc,pid,0,0,runs,1),EXR_ARGUMENT);

    before=state(doc);
    OK(exr_edit_table_set_width(doc,tid,12000));
    CHECK(exr_edit_find_block(doc,tid)->table->width_twips==12000);
    history(doc,before);
    REJECT(doc,exr_edit_table_set_width(doc,tid,0),EXR_ARGUMENT);
    REJECT(doc,exr_edit_table_set_width(doc,tid,-1),EXR_ARGUMENT);
    REJECT(doc,exr_edit_table_set_width(doc,pid,100),EXR_ARGUMENT);
    for (auto borders:{EXR_EDIT_BORDER_SINGLE,EXR_EDIT_BORDER_DOUBLE,EXR_EDIT_BORDER_NONE}) {
        before=state(doc);
        OK(exr_edit_table_set_borders(doc,tid,borders));
        CHECK(exr_edit_find_block(doc,tid)->table->borders==borders);
        history(doc,before);
        saved=reopen(doc);
        const auto *t=of_kind(saved,EXR_EDIT_TABLE).at(0)->table;
        CHECK(t->borders==borders && t->width_twips==12000 && t->row_count==3 && t->column_count==3);
        CHECK(texts(saved)==texts(doc));
        const auto xml=part_text(saved,"word/document.xml");
        const auto start=xml.find("<w:tblBorders"),stop=xml.find("</w:tblBorders>");
        CHECK(start!=std::string::npos && stop!=std::string::npos && start<stop);
        const auto value=borders==EXR_EDIT_BORDER_SINGLE?"\"single\"":borders==EXR_EDIT_BORDER_DOUBLE?"\"double\"":"\"nil\"";
        CHECK(occurrences(xml.substr(start,stop-start),value)==6); // four edges, two inner grids
        exr_edit_doc_free(saved);
    }
    REJECT(doc,exr_edit_table_set_borders(doc,tid,static_cast<exr_edit_borders>(3)),EXR_ARGUMENT);
    REJECT(doc,exr_edit_table_set_borders(doc,pid,EXR_EDIT_BORDER_SINGLE),EXR_ARGUMENT);

    before=state(doc);
    auto *tx=exr_edit_begin(doc);
    CHECK(tx);
    OK(exr_edit_table_set_width(doc,tid,5000));
    OK(exr_edit_table_set_borders(doc,tid,EXR_EDIT_BORDER_DOUBLE));
    OK(exr_edit_delete_table(doc,tid));
    CHECK(!exr_edit_find_block(doc,tid));
    CHECK(exr_edit_table_set_width(doc,tid,5000)==EXR_ARGUMENT);
    CHECK(exr_edit_commit(tx)==EXR_ARGUMENT && state(doc)==before);
    REJECT(doc,exr_edit_delete_table(doc,pid),EXR_ARGUMENT);
    REJECT(doc,exr_edit_delete_table(doc,0),EXR_ARGUMENT);
    OK(exr_edit_delete_table(doc,tid));
    CHECK(exr_edit_block_count(doc)==3 && !exr_edit_find_block(doc,tid) && of_kind(doc,EXR_EDIT_TABLE).empty());
    CHECK(exr_edit_delete_table(doc,tid)==EXR_ARGUMENT);
    history(doc,before);
    saved=reopen(doc);
    CHECK(exr_edit_block_count(saved)==3 && !has(part_text(saved,"word/document.xml"),"<w:tbl"));
    CHECK(texts(saved)==texts(doc));
    exr_edit_doc_free(saved);
    CHECK(exr_edit_table_set_cell_text(nullptr,tid,0,0,runs,1)==EXR_ARGUMENT);
    CHECK(exr_edit_table_set_width(nullptr,tid,1)==EXR_ARGUMENT);
    CHECK(exr_edit_table_set_borders(nullptr,tid,EXR_EDIT_BORDER_NONE)==EXR_ARGUMENT);
    CHECK(exr_edit_delete_table(nullptr,tid)==EXR_ARGUMENT);
    exr_edit_doc_free(doc);

    // Protected cells reject text while the rest of their table stays editable.
    const std::string words="seed";
    auto run=text_run(words);
    exr_edit_block paragraph{};
    paragraph.runs=&run;
    paragraph.run_count=1;
    exr_edit_cell cells[2]{};
    for (auto &c:cells) { c.blocks=&paragraph; c.block_count=1; }
    cells[1].unsupported=EXR_EDIT_CELL_SHADING;
    exr_edit_row row{};
    row.cells=cells;
    row.cell_count=2;
    exr_edit_table table{};
    table.rows=&row;
    table.row_count=1;
    table.column_count=2;
    table.width_twips=2000;
    exr_edit_block seed{};
    seed.kind=EXR_EDIT_TABLE;
    seed.table=&table;
    OK(exr_edit_doc_create(nullptr,0,&seed,1,nullptr,0,nullptr,&doc));
    const auto id=exr_edit_block_at(doc,0)->id;
    REJECT(doc,exr_edit_table_set_cell_text(doc,id,0,1,runs,1),EXR_UNSUPPORTED);
    OK(exr_edit_table_set_cell_text(doc,id,0,0,runs,1));
    CHECK(body_text(exr_edit_table_cell_block_at(doc,id,0,0,0))==plain);
    CHECK(body_text(exr_edit_table_cell_block_at(doc,id,0,1,0))==words);
    exr_edit_doc_free(doc);
}

struct Position { exr_status status; exr_edit_id paragraph; size_t run,offset; };
static Position position(const exr_edit_doc *doc,const exr_edit_block *block) {
    Position p{EXR_OK,99,99,99};
    p.status=exr_edit_image_position(doc,block,&p.paragraph,&p.run,&p.offset);
    return p;
}
static std::string payload(const exr_edit_block *b) {
    CHECK(b && b->image);
    return {static_cast<const char*>(b->image->data),b->image->size};
}
static void images(const std::string &dir,const std::string &fixtures) {
    auto *doc=read_docx(bytes(dir+"/image.docx"));
    const std::string media="word/media/checker.png";
    const auto png=part_text(doc,media);
    const auto content=texts(doc);
    const auto first=exr_edit_block_at(doc,0)->id,owner=exr_edit_block_at(doc,1)->id;
    const auto *picture=of_kind(doc,EXR_EDIT_IMAGE).at(0);
    CHECK(exr_edit_block_count(doc)==4 && exr_edit_block_at(doc,2)==picture);
    CHECK(picture->image->format==EXR_EDIT_IMAGE_PNG && !picture->image->jpeg && payload(picture)==png);
    CHECK(picture->image->width_emu==76200 && picture->image->height_emu==76200);
    const auto imported=picture->id,anchor=picture->image->anchor_run_id;
    // The offset addresses the drawing inside the current owning run.
    const auto located=[&](size_t run) {
        const auto *b=of_kind(doc,EXR_EDIT_IMAGE).at(0);
        const auto at=position(doc,b);
        CHECK(at.status==EXR_OK && at.paragraph==owner && at.run==run);
        const auto &r=exr_edit_find_block(doc,owner)->runs[run];
        CHECK(r.id==anchor && r.kind==EXR_EDIT_OPAQUE_RUN && at.offset<r.opaque_size);
        CHECK(!std::memcmp(static_cast<const char*>(r.opaque_xml)+at.offset,"<w:drawing",10));
    };
    located(1);
    auto *tx=exr_edit_begin(doc);
    OK(exr_edit_insert_run(doc,tx,owner,0,"moved ",6,nullptr));
    located(2);
    OK(exr_edit_rollback(tx));
    located(1);

    // Only current image views from this document are accepted.
    picture=of_kind(doc,EXR_EDIT_IMAGE).at(0);
    auto *other=read_docx(bytes(dir+"/image.docx"));
    const exr_edit_block copy=*picture;
    for (const auto *b:{static_cast<const exr_edit_block*>(nullptr),&copy,exr_edit_block_at(doc,0),of_kind(other,EXR_EDIT_IMAGE).at(0)}) {
        const auto at=position(doc,b);
        CHECK(at.status==EXR_ARGUMENT && !at.paragraph && !at.run && !at.offset);
    }
    exr_edit_doc_free(other);
    const auto none=position(nullptr,picture);
    CHECK(none.status==EXR_ARGUMENT && !none.paragraph && !none.run && !none.offset);
    exr_edit_id id=99;
    size_t run=99,offset=99;
    CHECK(exr_edit_image_position(doc,picture,nullptr,&run,&offset)==EXR_ARGUMENT && !run && !offset);
    run=offset=99;
    CHECK(exr_edit_image_position(doc,picture,&id,nullptr,&offset)==EXR_ARGUMENT && !id && !offset);
    id=run=99;
    CHECK(exr_edit_image_position(doc,picture,&id,&run,nullptr)==EXR_ARGUMENT && !id && !run);

    // Insert the borrowed payload of an existing view, then an owned JPEG that
    // is destroyed right after the call.
    auto before=state(doc);
    exr_edit_id small=0,photo=0;
    OK(exr_edit_insert_image(doc,first,picture->image->data,picture->image->size,12.5,24.25,&small));
    CHECK(small && exr_edit_block_count(doc)==5 && exr_edit_block_at(doc,1)->id==small);
    history(doc,before);
    const auto jpeg=bytes(fixtures+"/pdf-images/baseline.jpg");
    {
        auto scratch=jpeg;
        OK(exr_edit_insert_image(doc,0,scratch.data(),scratch.size(),72,36,&photo));
        std::memset(&scratch[0],0,scratch.size());
    }
    CHECK(exr_edit_block_at(doc,0)->id==photo && photo!=small);
    const struct { exr_edit_id id; const std::string &data; unsigned format; int64_t width,height; } inserted[]={
        {photo,jpeg,EXR_EDIT_IMAGE_JPEG,914400,457200},{small,png,EXR_EDIT_IMAGE_PNG,158750,307975}};
    for (const auto &want:inserted) {
        const auto *b=exr_edit_find_block(doc,want.id);
        CHECK(b && b->kind==EXR_EDIT_IMAGE && payload(b)==want.data);
        CHECK(b->image->format==want.format && (b->image->jpeg!=0)==(want.format==EXR_EDIT_IMAGE_JPEG));
        CHECK(b->image->width_emu==want.width && b->image->height_emu==want.height && !b->image->anchor_run_id);
        const auto at=position(doc,b);
        CHECK(at.status==EXR_OK && !at.paragraph && !at.run && !at.offset);
    }
    auto *saved=reopen(doc);
    auto views=of_kind(saved,EXR_EDIT_IMAGE);
    CHECK(views.size()==3 && payload(views[0])==jpeg && payload(views[1])==png && payload(views[2])==png);
    CHECK(views[0]->image->width_emu==914400 && views[1]->image->height_emu==307975 && views[2]->image->width_emu==76200);
    for (const auto *b:views) {
        const auto at=position(saved,b); // now anchored in document paragraphs
        const auto *p=exr_edit_find_block(saved,at.paragraph);
        CHECK(at.status==EXR_OK && p && p->kind==EXR_EDIT_PARAGRAPH && at.run<p->run_count);
        CHECK(p->runs[at.run].id==b->image->anchor_run_id);
    }
    CHECK(part_text(saved,media)==png && has(part_text(saved,"[Content_Types].xml"),"image/jpeg"));
    exr_edit_doc_free(saved);

    const auto insert=[&](exr_edit_id after,const void *data,size_t size,double w,double h) {
        exr_edit_id out=99;
        const auto result=exr_edit_insert_image(doc,after,data,size,w,h,&out);
        CHECK(!out);
        return result;
    };
    const std::string fake="this is a text file renamed to .png";
    REJECT(doc,insert(0,nullptr,png.size(),1,1),EXR_ARGUMENT);
    REJECT(doc,insert(0,png.data(),0,1,1),EXR_ARGUMENT);
    REJECT(doc,insert(UINT64_MAX,png.data(),png.size(),1,1),EXR_ARGUMENT);
    for (double bad:{0.,-1.,static_cast<double>(NAN),static_cast<double>(INFINITY),1e12}) {
        REJECT(doc,insert(0,png.data(),png.size(),bad,1),EXR_ARGUMENT);
        REJECT(doc,insert(0,png.data(),png.size(),1,bad),EXR_ARGUMENT);
    }
    REJECT(doc,insert(0,fake.data(),fake.size(),1,1),EXR_FORMAT);
    REJECT(doc,exr_edit_insert_image(doc,0,png.data(),png.size(),1,1,nullptr),EXR_ARGUMENT);
    id=99;
    CHECK(exr_edit_insert_image(nullptr,0,png.data(),png.size(),1,1,&id)==EXR_ARGUMENT && !id);

    // Standalone blocks disappear alone. An imported picture is deleted through
    // its view, its run or its paragraph; the text always remains.
    before=state(doc);
    OK(exr_edit_delete_image(doc,photo));
    CHECK(!exr_edit_find_block(doc,photo) && exr_edit_find_block(doc,small) && of_kind(doc,EXR_EDIT_IMAGE).size()==2);
    history(doc,before);
    OK(exr_edit_delete_image(doc,small));
    REJECT(doc,exr_edit_delete_image(doc,small),EXR_ARGUMENT);
    REJECT(doc,exr_edit_delete_image(doc,0),EXR_ARGUMENT);
    REJECT(doc,exr_edit_delete_image(doc,first),EXR_ARGUMENT); // a paragraph without drawings
    CHECK(exr_edit_delete_image(nullptr,imported)==EXR_ARGUMENT);
    for (auto target:{imported,anchor,owner}) {
        before=state(doc);
        OK(exr_edit_delete_image(doc,target));
        CHECK(of_kind(doc,EXR_EDIT_IMAGE).empty() && exr_edit_block_count(doc)==3 && texts(doc)==content);
        saved=reopen(doc);
        CHECK(of_kind(saved,EXR_EDIT_IMAGE).empty() && texts(saved)==content);
        CHECK(!has(part_text(saved,"word/document.xml"),"<w:drawing"));
        // Unused media and its relationship are pruned on export.
        CHECK(!part(saved,media) && !has(part_text(saved,"word/_rels/document.xml.rels"),"checker.png"));
        exr_edit_doc_free(saved);
        history(doc,before);
        OK(exr_edit_undo(doc));
        CHECK(state(doc)==before);
        located(1);
    }
    saved=reopen(doc);
    CHECK(part_text(saved,media)==png && of_kind(saved,EXR_EDIT_IMAGE).size()==1);
    exr_edit_doc_free(saved);
    exr_edit_doc_free(doc);
}

// ---- Publications ----------------------------------------------------------

struct Part { std::string id,path,title,text; int linear; };
static bool operator==(const Part &a,const Part &b) {
    return a.id==b.id && a.path==b.path && a.title==b.title && a.text==b.text && a.linear==b.linear;
}
struct Book { std::string title; std::vector<Part> parts; };
static bool operator==(const Book &a,const Book &b) { return a.title==b.title && a.parts==b.parts; }
static std::string text_of(const exr_document *doc) {
    size_t n=0;
    const char *s=exr_document_text(doc,&n);
    CHECK(s);
    return {s,n};
}
// Copies everything out, and releases the publication.
static Book take(exr_publication *book) {
    CHECK(book);
    Book result{exr_publication_title(book),{}};
    size_t n=0;
    const auto *parts=exr_publication_parts(book,&n);
    for (size_t i=0;i<n;++i) {
        exr_document *doc=nullptr;
        OK(exr_publication_load(book,i,&doc,&err));
        result.parts.push_back({parts[i].id,parts[i].path,parts[i].title,text_of(doc),parts[i].in_reading_order});
        exr_document_free(doc);
    }
    exr_publication_free(book);
    return result;
}
static auto *const sentinel=reinterpret_cast<exr_publication*>(&err);

struct Reader { std::string data; int releases=0,reads=0; bool fail=false; };
static size_t read_at(void *context,uint64_t offset,void *buffer,size_t size) {
    auto &r=*static_cast<Reader*>(context);
    ++r.reads;
    if (r.fail || offset>=r.data.size()) return 0;
    auto n=r.data.size()-static_cast<size_t>(offset);
    if (n>size) n=size;
    if (n>13) n=13; // short reads are retried by the engine
    std::memcpy(buffer,r.data.data()+offset,n);
    return n;
}
static void release(void *context) { ++static_cast<Reader*>(context)->releases; }
static exr_source source_for(Reader &reader) {
    exr_source s{};
    s.size=reader.data.size();
    s.read_at=read_at;
    s.release=release;
    s.context=&reader;
    return s;
}

// The passphrase is optional and ignored for books without protection.
static const char *const phrases[]={nullptr,"","unused"};
static void open_paths_and_memory(const std::string &dir,const std::filesystem::path &out) {
    const struct { const char *name; exr_format format; } books[]={
        {"sample.epub",EXR_EPUB},{"sample.fb2",EXR_FB2},{"sample.mobi",EXR_MOBI}};
    for (const auto &b:books) {
        const auto file=dir+"/"+b.name;
        const auto data=bytes(file);
        exr_publication *p=nullptr;
        OK(exr_publication_open(file.c_str(),&p,&err));
        const auto expected=take(p);
        CHECK(!expected.parts.empty() && !expected.parts[0].text.empty());
        // Paths are UTF-8 on every platform.
        const auto unicode=std::string(u8"扩展-é-")+b.name;
        const auto target=out/std::filesystem::u8path(unicode);
        std::filesystem::copy_file(file,target,std::filesystem::copy_options::overwrite_existing);
        for (const auto *phrase:phrases) {
            p=sentinel;
            OK(exr_publication_open_ex(file.c_str(),phrase,&p,&err));
            CHECK(p!=sentinel && err.code==EXR_OK && take(p)==expected);
            p=nullptr;
            OK(exr_publication_open_ex(target.u8string().c_str(),phrase,&p,nullptr));
            CHECK(take(p)==expected);
            // The phrase is borrowed for the call only; every part loads later.
            std::string scratch=phrase?phrase:"";
            p=sentinel;
            OK(exr_publication_open_memory_ex(b.format,data.data(),data.size(),phrase?scratch.c_str():nullptr,&p,&err));
            scratch.assign(scratch.size(),'?');
            CHECK(p!=sentinel && err.code==EXR_OK && take(p)==expected);
        }
        CHECK(std::filesystem::remove(target)); // closed books keep no file handle
    }
    const auto epub=bytes(dir+"/sample.epub");
    const std::string garbage="not a zip archive";
    exr_publication *p=sentinel;
    CHECK(exr_publication_open_ex(nullptr,nullptr,&p,&err)==EXR_ARGUMENT && !p && err.code==EXR_ARGUMENT);
    p=sentinel;
    CHECK(exr_publication_open_ex((dir+"/missing.epub").c_str(),"unused",&p,&err)==EXR_IO && !p && err.code==EXR_IO);
    p=sentinel;
    CHECK(exr_publication_open_ex((dir+"/sample.html").c_str(),nullptr,&p,&err)==EXR_FORMAT && !p && err.code==EXR_FORMAT);
    CHECK(exr_publication_open_ex((dir+"/sample.epub").c_str(),nullptr,nullptr,&err)==EXR_ARGUMENT);
    const struct { exr_format format; const void *data; size_t size; exr_status status; } bad[]={
        {EXR_EPUB,nullptr,0,EXR_ARGUMENT},{EXR_EPUB,garbage.data(),garbage.size(),EXR_FORMAT},
        {EXR_EPUB,epub.data(),epub.size()/2,EXR_FORMAT},{EXR_HTML,epub.data(),epub.size(),EXR_FORMAT},
        {EXR_DOCX,epub.data(),epub.size(),EXR_FORMAT}};
    for (const auto &input:bad) {
        p=sentinel;
        err={};
        CHECK(exr_publication_open_memory_ex(input.format,input.data,input.size,"unused",&p,&err)==input.status);
        CHECK(!p && err.code==input.status);
    }
    CHECK(exr_publication_open_memory_ex(EXR_EPUB,epub.data(),epub.size(),nullptr,nullptr,&err)==EXR_ARGUMENT);
}
static void open_sources(const std::string &dir) {
    const auto epub=bytes(dir+"/sample.epub");
    exr_publication *p=nullptr;
    OK(exr_publication_open_memory(EXR_EPUB,epub.data(),epub.size(),&p,&err));
    const auto expected=take(p);
    for (const auto *phrase:phrases) {
        Reader reader{epub};
        p=sentinel;
        {
            auto source=source_for(reader); // the descriptor itself is not retained
            OK(exr_publication_open_source_ex(&source,phrase,&p,&err));
            std::memset(&source,0,sizeof(source));
        }
        CHECK(p!=sentinel && reader.reads && !reader.releases && err.code==EXR_OK);
        const auto reads=reader.reads;
        exr_document *doc=nullptr;
        OK(exr_publication_load(p,0,&doc,&err));
        CHECK(reader.reads>reads); // parts are decoded on demand
        CHECK(text_of(doc)==expected.parts[0].text);
        // Retained documents may outlive the publication.
        exr_publication_free(p);
        CHECK(text_of(doc)==expected.parts[0].text);
        exr_document_free(doc);
        CHECK(reader.releases==1);

        Reader again{epub};
        const auto source=source_for(again);
        OK(exr_publication_open_source_ex(&source,phrase,&p,&err));
        CHECK(take(p)==expected && again.releases==1);
    }
    // Ownership stays with the host after every failure.
    Reader broken{epub};
    broken.fail=true;
    auto source=source_for(broken);
    p=sentinel;
    CHECK(exr_publication_open_source_ex(&source,nullptr,&p,&err)==EXR_IO && !p && err.code==EXR_IO && !broken.releases);
    Reader wrong{bytes(dir+"/sample.mobi")};
    source=source_for(wrong);
    p=sentinel;
    CHECK(exr_publication_open_source_ex(&source,"unused",&p,&err)==EXR_FORMAT && !p && !wrong.releases);
    p=sentinel;
    CHECK(exr_publication_open_source_ex(nullptr,nullptr,&p,&err)==EXR_ARGUMENT && !p);
    Reader good{epub};
    source=source_for(good);
    CHECK(exr_publication_open_source_ex(&source,nullptr,nullptr,&err)==EXR_ARGUMENT && !good.releases);
    source.read_at=nullptr;
    p=sentinel;
    CHECK(exr_publication_open_source_ex(&source,nullptr,&p,&err)==EXR_ARGUMENT && !p && !good.releases);
}

static const char *const chapters[]={u8"alpha 中文 alpha","alpha auxiliary",u8"beta alpha é"};
static exr_status load_chapter(void*,size_t index,exr_document **out,exr_error *error) {
    return exr_document_open_memory(EXR_TXT,chapters[index],std::strlen(chapters[index]),out,error);
}
static exr_publication *chapters_book() {
    const exr_part parts[]={{"a","a.txt","A",1},{"aux","aux.txt","Aux",0},{"b","b.txt","B",1}};
    exr_publication_input input{};
    input.title="Index";
    input.parts=parts;
    input.part_count=3;
    input.load=load_chapter;
    exr_publication *p=nullptr;
    OK(exr_publication_create(&input,&p,&err));
    return p;
}
static exr_index_stats info(exr_publication *p) {
    exr_index_stats s;
    std::memset(&s,0xff,sizeof(s));
    OK(exr_publication_index_info(p,&s,&err));
    CHECK(err.code==EXR_OK);
    return s;
}
static bool same(const exr_index_stats &a,const exr_index_stats &b) {
    return a.text_bytes==b.text_bytes && a.memory_bytes==b.memory_bytes && a.peak_memory_bytes==b.peak_memory_bytes &&
        a.disk_bytes==b.disk_bytes && a.indexed_parts==b.indexed_parts && a.total_parts==b.total_parts && a.complete==b.complete;
}
static size_t hits(exr_publication *p,const char *needle) {
    exr_index_cursor cursor{};
    size_t n=99;
    OK(exr_publication_index_search(p,needle,0,&cursor,0,nullptr,nullptr,nullptr,&n,&err));
    CHECK(cursor.done);
    return n;
}
static void index_info(const std::string &dir,const std::filesystem::path &out) {
    auto *p=chapters_book();
    auto s=info(p);
    CHECK(s.total_parts==3 && !s.indexed_parts && !s.complete);
    CHECK(!s.text_bytes && !s.memory_bytes && !s.peak_memory_bytes && !s.disk_bytes);

    // One directory entry at a time; the auxiliary entry contributes no text.
    const size_t a=std::strlen(chapters[0]),b=std::strlen(chapters[2]);
    const size_t text[]={a,a,a+b};
    size_t disk=0;
    exr_index_stats built{};
    for (size_t i=0;i<3;++i) {
        OK(exr_publication_index_build(p,4096,1,nullptr,&built,&err));
        s=info(p);
        CHECK(same(s,built) && same(s,info(p))); // a pure query
        CHECK(s.indexed_parts==i+1 && s.total_parts==3 && s.complete==(i==2) && s.text_bytes==text[i]);
        CHECK(s.memory_bytes && s.memory_bytes<=s.peak_memory_bytes && s.peak_memory_bytes<=4096);
        // Text spills to disk. Any further index records are engine-specific.
        CHECK(i==1?s.disk_bytes==disk:s.disk_bytes>=disk+text[i]-(i?text[i-1]:0));
        disk=s.disk_bytes;
        if (!i) OK(exr_publication_index_save(p,(out/"sdk-partial.idx").u8string().c_str(),"v1",nullptr,&err));
    }
    const auto complete=info(p);
    CHECK(hits(p,"alpha")==3 && hits(p,u8"中文")==1 && hits(p,"auxiliary")==0 && same(info(p),complete));
    const auto file=(out/"sdk-complete.idx").u8string();
    OK(exr_publication_index_save(p,file.c_str(),"v1",nullptr,&err));
    CHECK(std::filesystem::file_size(std::filesystem::u8path(file))>=complete.disk_bytes);
    exr_publication_free(p);

    // Counters come back from disk before any part is parsed.
    p=chapters_book();
    OK(exr_publication_index_load(p,(out/"sdk-partial.idx").u8string().c_str(),"v1",512,nullptr,&built,&err));
    s=info(p);
    CHECK(same(s,built) && s.indexed_parts==1 && s.text_bytes==a && !s.complete && s.memory_bytes<=512);
    OK(exr_publication_index_load(p,file.c_str(),"v1",512,nullptr,&built,&err));
    s=info(p);
    CHECK(same(s,built) && s.complete && s.indexed_parts==3 && s.text_bytes==a+b && s.disk_bytes==complete.disk_bytes);
    // A stale revision fails and keeps the loaded index.
    CHECK(exr_publication_index_load(p,file.c_str(),"v2",512,nullptr,&built,&err)==EXR_FORMAT);
    CHECK(same(info(p),s) && hits(p,"alpha")==3);

    std::memset(&s,0xff,sizeof(s));
    CHECK(exr_publication_index_info(nullptr,&s,&err)==EXR_ARGUMENT && err.code==EXR_ARGUMENT);
    CHECK(same(s,exr_index_stats{}));
    CHECK(exr_publication_index_info(p,nullptr,&err)==EXR_ARGUMENT && err.code==EXR_ARGUMENT);
    CHECK(exr_publication_index_info(p,&s,nullptr)==EXR_OK && s.complete);
    exr_publication_free(p);
    CHECK(std::filesystem::remove(std::filesystem::u8path(file)) && std::filesystem::remove(out/"sdk-partial.idx"));

    // File-backed books report the same projection as their loaded parts.
    OK(exr_publication_open_ex((dir+"/sample.epub").c_str(),nullptr,&p,&err));
    CHECK(!info(p).indexed_parts);
    OK(exr_publication_index_build(p,0,0,nullptr,nullptr,&err));
    s=info(p);
    size_t n=0;
    for (const auto &item:take(p).parts) if (item.linear) n+=item.text.size();
    CHECK(s.complete && n && s.text_bytes==n && s.indexed_parts==s.total_parts);
}

int main(int argc,char **argv) {
    CHECK(argc==3);
    const std::string dir=argv[1],edit=dir+"/docx-edit";
    const auto out=std::filesystem::u8path(argv[2]);
    reading(edit);
    inserted_runs(edit);
    footnotes(edit);
    tables(edit);
    images(edit,dir);
    open_paths_and_memory(dir,out);
    open_sources(dir);
    index_info(dir,out);
    std::printf("%d extended SDK checks passed\n",checks);
}
