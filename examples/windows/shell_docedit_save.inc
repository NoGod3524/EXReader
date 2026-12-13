/* SPDX-License-Identifier: MIT */
/* L11: included by shell_docedit.inc in place of its original de_save(). */
static int de_save_to(const char *destination) {
  void *bytes=NULL;size_t size=0;exr_error error={0};
  wchar_t absolute[MAX_PATH];DWORD failure=ERROR_SUCCESS;
  char *path=NULL;
  if(!de.doc)return 0;
  de_save_error=0;
  wchar_t *input=destination ? host_wide(destination,strlen(destination)):NULL;
  DWORD length=input ? GetFullPathNameW(input,MAX_PATH,absolute,NULL):0;
  free(input);
  if(!length || length>=MAX_PATH) {failure=ERROR_BAD_PATHNAME;goto done;}
  path=host_utf8(absolute);
  if(!path || strlen(path)>=sizeof(de.path)) {
    failure=ERROR_FILENAME_EXCED_RANGE;goto done;
  }
  exr_status status=exr_edit_docx_write(de.doc,&bytes,&size,&error);
  if(status!=EXR_OK) {free(path);de_error(L"无法生成 DOCX",status,&error);return 0;}
  failure=de_write_docx(absolute,bytes,size);
done:
  exr_free(bytes);
  if(failure) {
    de_save_error=failure;
    if(failure==ERROR_UNABLE_TO_MOVE_REPLACEMENT_2) {free(path);return 0;}
    wchar_t reason[512]=L"",message[768];
    FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM|FORMAT_MESSAGE_IGNORE_INSERTS,NULL,
      de_save_error,0,reason,512,NULL);
    swprintf(message,768,L"无法保存 DOCX（%lu）：%ls 修改仍保留在编辑器中。",
      (unsigned long)de_save_error,reason);
    free(path);set_status(message);return 0;
  }
  strcpy(de.path,path);free(path);
  const wchar_t *name=wcsrchr(absolute,L'\\');
  copy_wstring(de.title,512,name ? name+1:absolute);
  de.dirty=0;de.saved=1;de_title();
  set_status(L"DOCX 已保存。");
  if(g.has_current) {
    shelf_book *book=shelf_find(g.current.id);
    if(book) {
      char *recent_path=host_strdup(de.path);
      if(recent_path) {free(book->path);book->path=recent_path;}
      book->book_hash[0]=0;
      shelf_opened();shelf_refresh();
    }
  }
  return 1;
}
static int de_save(void) {return de_save_to(de.path);}
/* UTF-8 injection is the same path used by the native dialog and console tests. */
static int de_save_as(const char *injected_path) {
  if(!de.doc)return 0;
  if(injected_path)return de_save_to(injected_path);
  if(!g.window) {set_status(L"另存为需要目标路径。");return 0;}
  wchar_t path[MAX_PATH]=L"";
  wchar_t *current=host_wide(de.path,strlen(de.path));
  if(current) {copy_wstring(path,MAX_PATH,current);free(current);}
  OPENFILENAMEW dialog={0};dialog.lStructSize=sizeof(dialog);dialog.hwndOwner=g.window;
  dialog.lpstrTitle=L"另存为 DOCX";
  dialog.lpstrFilter=L"Word 文档 (*.docx)\0*.docx\0\0";
  dialog.lpstrFile=path;dialog.nMaxFile=MAX_PATH;dialog.lpstrDefExt=L"docx";
  dialog.Flags=OFN_OVERWRITEPROMPT|OFN_PATHMUSTEXIST|OFN_NOCHANGEDIR;
  if(!GetSaveFileNameW(&dialog)) {
    DWORD failure=CommDlgExtendedError();
    if(failure) {
      wchar_t message[160];swprintf(message,160,L"无法打开另存为对话框（%lu）。",(unsigned long)failure);
      set_status(message);
    }
    return 0;
  }
  char *utf8=host_utf8(path);
  if(!utf8) {set_status(L"另存为路径转换失败。");return 0;}
  int ok=de_save_to(utf8);free(utf8);return ok;
}
