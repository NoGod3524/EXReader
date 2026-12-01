/* SPDX-License-Identifier: MIT */
#if defined(__linux__) && !defined(_DEFAULT_SOURCE)
#define _DEFAULT_SOURCE
#endif
#include "base_internal.h"
#ifdef _WIN32
#include <windows.h>
#include <fcntl.h>
#include <io.h>
#include <wchar.h>
#else
#include <fcntl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>
#endif
exr_status exr_map_file(const char *path,exr_mapping *mapping,exr_error *error) {
  if(!path || !mapping) return exr_fail(error,EXR_ARGUMENT,"Invalid mapping arguments");
  memset(mapping,0,sizeof(*mapping));
#ifdef _WIN32
  { int length=MultiByteToWideChar(CP_UTF8,0,path,-1,NULL,0);wchar_t *wide;HANDLE file,section;LARGE_INTEGER size;void *address;
    if(length<=0) return exr_fail(error,EXR_ARGUMENT,"Publication path is not UTF-8");
    wide=malloc((size_t)length*sizeof(*wide));if(!wide) return exr_fail(error,EXR_MEMORY,"Mapping path allocation failed");
    MultiByteToWideChar(CP_UTF8,0,path,-1,wide,length);
    file=CreateFileW(wide,GENERIC_READ,FILE_SHARE_READ|FILE_SHARE_WRITE|FILE_SHARE_DELETE,NULL,OPEN_EXISTING,FILE_ATTRIBUTE_NORMAL,NULL);
    free(wide);
    if(file==INVALID_HANDLE_VALUE) return exr_fail(error,EXR_IO,"Cannot open mapped publication");
    if(!GetFileSizeEx(file,&size) || size.QuadPart<=0 || (uint64_t)size.QuadPart>SIZE_MAX) { CloseHandle(file);return exr_fail(error,EXR_LIMIT,"Invalid or oversized mapped publication"); }
    section=CreateFileMappingW(file,NULL,PAGE_READONLY,0,0,NULL);
    if(!section) { CloseHandle(file);return exr_fail(error,EXR_IO,"Cannot create publication mapping"); }
    address=MapViewOfFile(section,FILE_MAP_READ,0,0,0);
    if(!address) { CloseHandle(section);CloseHandle(file);return exr_fail(error,EXR_IO,"Cannot map publication view"); }
    mapping->address=address;mapping->size=(size_t)size.QuadPart;mapping->file=file;mapping->mapping=section;
    return EXR_OK;
  }
#else
  { int fd=open(path,O_RDONLY);struct stat info;void *address;
    if(fd<0) return exr_fail(error,EXR_IO,"Cannot open mapped publication");
    if(fstat(fd,&info) || info.st_size<=0 || (uint64_t)info.st_size>SIZE_MAX) { close(fd);return exr_fail(error,EXR_LIMIT,"Invalid or oversized mapped publication"); }
    address=mmap(NULL,(size_t)info.st_size,PROT_READ,MAP_PRIVATE,fd,0);
    close(fd);
    if(address==MAP_FAILED) return exr_fail(error,EXR_IO,"Cannot map publication");
    mapping->address=address;mapping->size=(size_t)info.st_size;
    return EXR_OK;
  }
#endif
}
#ifdef _WIN32
static FILE *snapshot_temp(void) {
  static volatile LONG serial;
  const wchar_t *var=L"TMP";
  DWORD cap=GetEnvironmentVariableW(var,NULL,0),used;
  if(!cap) { var=L"TEMP";cap=GetEnvironmentVariableW(var,NULL,0); }
  if(!cap) { var=NULL;cap=GetTempPathW(0,NULL); }
  if(!cap) return NULL;
  wchar_t *dir=malloc((size_t)cap*sizeof(*dir));
  if(!dir) return NULL;
  used=var ? GetEnvironmentVariableW(var,dir,cap) : GetTempPathW(cap,dir);
  DWORD full=used && used<cap ? GetFullPathNameW(dir,0,NULL,NULL) : 0;
  wchar_t *path=full ? malloc(((size_t)full+64)*sizeof(*path)) : NULL;
  if(!path) { free(dir);return NULL; }
  used=GetFullPathNameW(dir,full,path+8,NULL);
  free(dir);
  if(!used || used>=full) { free(path);return NULL; }
  wchar_t *name=path+8;
  if(wcsncmp(name,L"\\\\?\\",4)) {
    if(!wcsncmp(name,L"\\\\",2)) { name=path+2;memcpy(name,L"\\\\?\\UNC\\",8*sizeof(*name)); }
    else { name=path+4;memcpy(name,L"\\\\?\\",4*sizeof(*name)); }
  }
  wchar_t *tail=path+8+used;
  if(tail[-1]!=L'\\') *tail++=L'\\';
  HANDLE handle=INVALID_HANDLE_VALUE;
  for(unsigned attempt=0;attempt<64;attempt++) {
    swprintf(tail,48,L"exr-%lu-%lu.tmp",(unsigned long)GetCurrentProcessId(),(unsigned long)InterlockedIncrement(&serial));
    handle=CreateFileW(name,GENERIC_READ|GENERIC_WRITE,0,NULL,CREATE_NEW,
                       FILE_ATTRIBUTE_TEMPORARY|FILE_FLAG_DELETE_ON_CLOSE,NULL);
    if(handle!=INVALID_HANDLE_VALUE) break;
    DWORD err=GetLastError();
    if(err!=ERROR_FILE_EXISTS && err!=ERROR_ALREADY_EXISTS) break;
  }
  free(path);
  if(handle==INVALID_HANDLE_VALUE) return NULL;
  int fd=_open_osfhandle((intptr_t)handle,_O_RDWR|_O_BINARY);
  if(fd<0) { CloseHandle(handle);return NULL; }
  FILE *file=_fdopen(fd,"w+b");
  if(!file) _close(fd);
  return file;
}
#endif
/* Freeze a mutable input in a private, disk-backed file. The view outlives
   the temporary file handle, and parsing and storage see the same bytes. */
exr_status exr_map_file_snapshot(const char *path,uint64_t limit,exr_mapping *mapping,exr_error *e) {
  exr_source source={0};
  unsigned char chunk[64*1024];
  if(!path || !mapping) return exr_fail(e,EXR_ARGUMENT,"Invalid snapshot arguments");
  memset(mapping,0,sizeof(*mapping));
  exr_status status=exr_file_source_limit(path,limit<SIZE_MAX ? limit : SIZE_MAX,&source,e);
  if(status!=EXR_OK) return status;
#ifdef _WIN32
  FILE *spool=snapshot_temp();
#else
  FILE *spool=tmpfile();
#endif
  if(!spool) status=exr_fail(e,EXR_IO,"Cannot create PDF snapshot");
  if(status==EXR_OK && !source.size) status=exr_fail(e,EXR_FORMAT,"Empty PDF input");
  for(uint64_t at=0;status==EXR_OK && at<source.size;) {
    size_t n=source.size-at<sizeof(chunk) ? (size_t)(source.size-at) : sizeof(chunk);
    if(source.read_at(source.context,at,chunk,n)!=n || fwrite(chunk,1,n,spool)!=n)
      status=exr_fail(e,EXR_IO,"Cannot copy PDF to snapshot");
    at+=n;
  }
  source.release(source.context);
  if(status==EXR_OK && fflush(spool)) status=exr_fail(e,EXR_IO,"Cannot flush PDF snapshot");
  if(status==EXR_OK) {
#ifdef _WIN32
    HANDLE file=(HANDLE)_get_osfhandle(_fileno(spool));
    HANDLE section=CreateFileMappingW(file,NULL,PAGE_READONLY,0,0,NULL);
    void *address=section ? MapViewOfFile(section,FILE_MAP_READ,0,0,0) : NULL;
    if(address) *mapping=(exr_mapping){address,(size_t)source.size,NULL,section};
    else {
      if(section) CloseHandle(section);
      status=exr_fail(e,EXR_IO,"Cannot map PDF snapshot");
    }
#else
    void *address=mmap(NULL,(size_t)source.size,PROT_READ,MAP_PRIVATE,fileno(spool),0);
    if(address!=MAP_FAILED) *mapping=(exr_mapping){address,(size_t)source.size,NULL,NULL};
    else status=exr_fail(e,EXR_IO,"Cannot map PDF snapshot");
#endif
  }
  if(spool) fclose(spool);
  return status;
}
exr_status exr_map_anonymous(size_t size,exr_mapping *mapping,exr_error *error) {
  if(!mapping || !size) return exr_fail(error,EXR_ARGUMENT,"Invalid anonymous mapping arguments");
  memset(mapping,0,sizeof(*mapping));
#ifdef _WIN32
  { HANDLE section;void *address;ULONGLONG length=(ULONGLONG)size;
    section=CreateFileMappingW(INVALID_HANDLE_VALUE,NULL,PAGE_READWRITE,(DWORD)(length>>32),(DWORD)(length&0xffffffffu),NULL);
    if(!section) return exr_fail(error,EXR_MEMORY,"Cannot create anonymous mapping");
    address=MapViewOfFile(section,FILE_MAP_READ|FILE_MAP_WRITE,0,0,0);
    if(!address) { CloseHandle(section);return exr_fail(error,EXR_MEMORY,"Cannot map anonymous view"); }
    mapping->address=address;mapping->size=size;mapping->mapping=section;
    return EXR_OK;
  }
#else
#ifndef MAP_ANONYMOUS
#define MAP_ANONYMOUS MAP_ANON
#endif
  { void *address=mmap(NULL,size,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    if(address==MAP_FAILED) return exr_fail(error,EXR_MEMORY,"Cannot map anonymous storage");
    mapping->address=address;mapping->size=size;
    return EXR_OK;
  }
#endif
}
void exr_unmap(exr_mapping *mapping) {
  if(!mapping) return;
#ifdef _WIN32
  if(mapping->address) UnmapViewOfFile(mapping->address);
  if(mapping->mapping) CloseHandle((HANDLE)mapping->mapping);
  if(mapping->file) CloseHandle((HANDLE)mapping->file);
#else
  if(mapping->address) munmap(mapping->address,mapping->size);
#endif
  memset(mapping,0,sizeof(*mapping));
}
