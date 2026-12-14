/* SPDX-License-Identifier: MIT */
/* Offline path checks for a verified PDF signer. Only caller-selected roots
   enter the trust store. Embedded certificates are untrusted candidates. */
#include "pdf_internal.h"

static int decimal(const unsigned char *text,unsigned count) {
  int n=0;
  while(count--) {
    unsigned digit=*text++-'0';
    if(digit>9) return -1;
    n=n*10+(int)digit;
  }
  return n;
}
int exr_pdf_utc_time(const unsigned char *bytes,size_t size) {
  static const int days[]={0,31,28,31,30,31,30,31,31,30,31,30,31};
  if(size<15 || size>31 || bytes[size-1]!='Z') return 0;
  if(size>15 && (bytes[14]!='.' || size==16 || bytes[size-2]=='0')) return 0;
  for(size_t i=15;i+1<size;i++) if(bytes[i]<'0' || bytes[i]>'9') return 0;
  int year=decimal(bytes,4),month=decimal(bytes+4,2),day=decimal(bytes+6,2);
  int h=decimal(bytes+8,2),m=decimal(bytes+10,2),s=decimal(bytes+12,2);
  int leap=year%4==0 && (year%100!=0 || year%400==0);
  return year>0 && month>=1 && month<=12 && day>=1 && day<=days[month]+(month==2 && leap) &&
    h>=0 && h<24 && m>=0 && m<60 && s>=0 && s<60;
}

exr_status exr_pdf_check_trust_options(const exr_pdf_trust_options *o,exr_error *e) {
  if(!o) return EXR_OK;
  if(o->struct_size!=sizeof(*o) || !o->anchors || !o->anchors_size || (!o->crls && o->crls_size) ||
     o->time_utc[15] || !exr_pdf_utc_time((const unsigned char *)o->time_utc,15))
    return exr_fail(e,EXR_ARGUMENT,"Expected DER trust anchors and verification time YYYYMMDDHHMMSSZ");
  if(o->anchors_size>4u*1024*1024 || o->crls_size>4u*1024*1024)
    return exr_fail(e,EXR_LIMIT,"PDF trust input exceeds 4 MiB per bundle");
  return EXR_OK;
}

#ifdef EXR_ENABLE_PDF_CRYPTO
#include <mbedtls/x509_crt.h>
#include <mbedtls/x509_crl.h>
#include <mbedtls/asn1.h>

static mbedtls_x509_time instant(const char *utc) {
  const unsigned char *b=(const unsigned char *)utc;
  mbedtls_x509_time t={decimal(b,4),decimal(b+4,2),decimal(b+6,2),
                       decimal(b+8,2),decimal(b+10,2),decimal(b+12,2)};
  return t;
}
static int equal(const mbedtls_x509_buf *b,const void *p,size_t n) {
  return b->len==n && !memcmp(b->p,p,n);
}
static int get(unsigned char **p,const unsigned char *end,int tag,size_t *len) {
  return !mbedtls_asn1_get_tag(p,end,len,tag);
}
/* RFC 3161 2.3 requires a critical, single-purpose time-stamping EKU.
   Mbed TLS exposes the purposes but not the critical bit. Read that bit
   only in the parsed certificate's extension list. */
static int critical_timestamp(const mbedtls_x509_crt *crt) {
  unsigned char *p=crt->v3_ext.p;
  if(!p || !crt->v3_ext.len) return 0;
  const unsigned char *end=p+crt->v3_ext.len;
  size_t len;
  if(!get(&p,end,0x30,&len) || p+len!=end) return 0;
  while(p<end) {
    if(!get(&p,end,0x30,&len)) return 0;
    const unsigned char *next=p+len;
    if(!get(&p,next,6,&len)) return 0;
    int eku=len==3 && !memcmp(p,"\x55\x1d\x25",3);
    p+=len;
    if(eku) {
      if(!get(&p,next,1,&len) || len!=1 || *p++!=0xff ||
         !get(&p,next,4,&len) || len!=12 || p+len!=next) return 0;
      return !memcmp(p,"\x30\x0a\x06\x08\x2b\x06\x01\x05\x05\x07\x03\x08",12);
    }
    p=(unsigned char *)next;
  }
  return 0;
}
static int signing_usage(const mbedtls_x509_crt *crt) {
  return !crt->MBEDTLS_PRIVATE(ca_istrue) &&
    (!mbedtls_x509_crt_check_key_usage(crt,MBEDTLS_X509_KU_DIGITAL_SIGNATURE) ||
     !mbedtls_x509_crt_check_key_usage(crt,MBEDTLS_X509_KU_NON_REPUDIATION));
}
static int purpose(const mbedtls_x509_crt *crt,int tsa) {
  /* RFC 9336 id-kp-documentSigning or id-kp-timeStamping. An omitted EKU
     does not restrict a document signer. A TSA leaf has stricter rules. */
  const mbedtls_x509_sequence *entry=&crt->ext_key_usage;
  if(!entry->buf.p) return 1;
  for(;entry;entry=entry->next) {
    if(equal(&entry->buf,"\x55\x1d\x25\x00",4) ||
       equal(&entry->buf,tsa ? "\x2b\x06\x01\x05\x05\x07\x03\x08" : "\x2b\x06\x01\x05\x05\x07\x03\x24",8))
      return 1;
  }
  return 0;
}
static int bundle(const void *data,size_t size,mbedtls_x509_crt *chain,mbedtls_x509_crl *crls,
                  const unsigned char *skip) {
  unsigned char *p=(unsigned char *)data;
  if(!size) return 1;
  const unsigned char *end=p+size;
  unsigned count=0;
  while(p<end) {
    const unsigned char *start=p;
    size_t len;
    if(++count>32 || !get(&p,end,0x30,&len)) return 0;
    p+=len;
    if(start==skip) continue;
    if(crls ? mbedtls_x509_crl_parse_der(crls,start,(size_t)(p-start)) :
              mbedtls_x509_crt_parse_der_nocopy(chain,start,(size_t)(p-start))) return 0;
  }
  return 1;
}
typedef struct {
  mbedtls_x509_time at;
  const mbedtls_x509_crt *path[32];
  unsigned count;
  int tsa;
} validation;
static int visit(void *context,mbedtls_x509_crt *crt,int depth,uint32_t *flags) {
  validation *v=context;
  if(depth<0 || depth>=32) return MBEDTLS_ERR_X509_FATAL_ERROR;
  v->path[depth]=crt;
  if((unsigned)depth>=v->count) v->count=(unsigned)depth+1;
  /* The host supplies an explicit instant. The crypto build has no system
     clock. Add failures without clearing any library verification flags. */
  if(mbedtls_x509_time_cmp(&crt->valid_from,&v->at)>0) *flags|=MBEDTLS_X509_BADCERT_FUTURE;
  if(mbedtls_x509_time_cmp(&crt->valid_to,&v->at)<0) *flags|=MBEDTLS_X509_BADCERT_EXPIRED;
  if(!depth && !signing_usage(crt)) *flags|=MBEDTLS_X509_BADCERT_KEY_USAGE;
  if(!purpose(crt,v->tsa)) *flags|=MBEDTLS_X509_BADCERT_EXT_KEY_USAGE;
  return 0;
}
static exr_pdf_chain_state chain_result(uint32_t flags) {
  if(flags&MBEDTLS_X509_BADCERT_NOT_TRUSTED) return EXR_PDF_CHAIN_UNTRUSTED;
  if(flags&MBEDTLS_X509_BADCERT_EXPIRED) return EXR_PDF_CHAIN_EXPIRED;
  if(flags&MBEDTLS_X509_BADCERT_FUTURE) return EXR_PDF_CHAIN_FUTURE;
  if(flags&(MBEDTLS_X509_BADCERT_KEY_USAGE|MBEDTLS_X509_BADCERT_EXT_KEY_USAGE)) return EXR_PDF_CHAIN_USAGE;
  return flags ? EXR_PDF_CHAIN_INVALID : EXR_PDF_CHAIN_VALID;
}
/* Mbed TLS verifies issuer signatures, cRLSign and revoked serials. A
   successful path verification alone permits missing lists, so separately
   require one fresh full list per issuer before reporting CLEAR. */
static int complete_crls(const validation *v,const mbedtls_x509_crl *crls) {
  if(v->count<2) return 0;
  for(unsigned i=1;i<v->count;i++) {
    const mbedtls_x509_buf *issuer=&v->path[i]->subject_raw;
    unsigned matches=0;
    for(const mbedtls_x509_crl *c=crls;c && c->version;c=c->next) {
      if(!equal(&c->issuer_raw,issuer->p,issuer->len)) continue;
      if(++matches>1 || mbedtls_x509_time_cmp(&c->this_update,&v->at)>0 ||
         mbedtls_x509_time_cmp(&c->next_update,&v->at)<=0) return 0;
    }
    if(!matches) return 0;
  }
  return 1;
}
exr_status exr_pdf_check_certificates(const unsigned char *leaf,size_t leaf_size,
  const unsigned char *certs,size_t certs_size,const exr_pdf_trust_options *policy,
  exr_pdf_signature_report *out,exr_error *e) {
  mbedtls_x509_crt chain,anchors;
  mbedtls_x509_crl lists;
  uint32_t flags=0;
  int tsa=out->timestamp_utc[0]!=0;
  exr_status status=EXR_OK;
  if(!policy && !tsa) return EXR_OK;
  mbedtls_x509_crt_init(&chain);mbedtls_x509_crt_init(&anchors);mbedtls_x509_crl_init(&lists);
  if(mbedtls_x509_crt_parse_der_nocopy(&chain,leaf,leaf_size)) {
    if(tsa) out->integrity.state=EXR_PDF_SIG_MALFORMED;
    else out->chain=EXR_PDF_CHAIN_INVALID;
    goto done;
  }
  if(tsa) {
    mbedtls_x509_time issued=instant(out->timestamp_utc);
    if(!signing_usage(&chain) || !critical_timestamp(&chain) ||
       mbedtls_x509_time_cmp(&chain.valid_from,&issued)>0 ||
       mbedtls_x509_time_cmp(&chain.valid_to,&issued)<0) {
      out->integrity.state=EXR_PDF_SIG_INVALID;
      goto done;
    }
  }
  if(!policy) goto done;
  if(!bundle(policy->anchors,policy->anchors_size,&anchors,NULL,NULL) ||
     !bundle(policy->crls,policy->crls_size,NULL,&lists,NULL)) {
    status=exr_fail(e,EXR_ARGUMENT,"Invalid DER root or CRL bundle");goto done;
  }
  for(const mbedtls_x509_crt *root=&anchors;root;root=root->next)
    if(!root->MBEDTLS_PRIVATE(ca_istrue) || mbedtls_x509_crt_check_key_usage(root,MBEDTLS_X509_KU_KEY_CERT_SIGN)) {
      status=exr_fail(e,EXR_ARGUMENT,"Expected CA trust anchors");goto done;
    }
  out->chain=EXR_PDF_CHAIN_INVALID;
  out->revocation=EXR_PDF_REVOCATION_UNKNOWN;
  if(!bundle(certs,certs_size,&chain,NULL,leaf)) goto done;
  validation v={.at=instant(policy->time_utc),.tsa=tsa};
  int ret=mbedtls_x509_crt_verify_with_profile(&chain,&anchors,NULL,&mbedtls_x509_crt_profile_default,
    NULL,&flags,visit,&v);
  if(ret && ret!=MBEDTLS_ERR_X509_CERT_VERIFY_FAILED) goto done;
  out->chain_length=v.count;
  out->chain=chain_result(flags);
  if(tsa && out->chain==EXR_PDF_CHAIN_VALID) {
    mbedtls_x509_time issued=instant(out->timestamp_utc);
    int cmp=mbedtls_x509_time_cmp(&issued,&v.at);
    if(cmp>0 || (!cmp && out->timestamp_utc[14]=='.')) out->chain=EXR_PDF_CHAIN_FUTURE;
  }
  if(out->chain!=EXR_PDF_CHAIN_VALID || !policy->crls_size) goto done;
  flags=0;
  ret=mbedtls_x509_crt_verify_with_profile(&chain,&anchors,&lists,&mbedtls_x509_crt_profile_default,
    NULL,&flags,NULL,NULL);
  if(ret==MBEDTLS_ERR_X509_CERT_VERIFY_FAILED && flags==MBEDTLS_X509_BADCERT_REVOKED)
    out->revocation=EXR_PDF_REVOCATION_REVOKED;
  else if(!ret && !flags && complete_crls(&v,&lists)) out->revocation=EXR_PDF_REVOCATION_CLEAR;
done:
  if(out->integrity.state!=EXR_PDF_SIG_VALID) out->timestamp_utc[0]=0;
  mbedtls_x509_crl_free(&lists);mbedtls_x509_crt_free(&anchors);mbedtls_x509_crt_free(&chain);
  return status;
}
#endif
