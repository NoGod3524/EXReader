/* SPDX-License-Identifier: MIT */
/* Detached CMS integrity for PDF 32000-1 12.8.3.3. The PDF parser proves
   which bytes the active Contents excludes. The CMS profile is deliberately
   narrow (RFC 5652 sections 5, 11). Mbed TLS verifies the RSA signature.
   No certificate chain or timestamp policy is implicit in this operation. */
#include "pdf_internal.h"
#ifdef EXR_ENABLE_PDF_CRYPTO
#include <mbedtls/md.h>
#include <mbedtls/rsa.h>
#include <mbedtls/sha256.h>

typedef struct { const unsigned char *p; size_t n; } der;
#define DER_BYTES(s) ((der){(const unsigned char *)(s),sizeof(s)-1})
#define PKCS1 "\x2a\x86\x48\x86\xf7\x0d\x01\x01"
#define PKCS7 "\x2a\x86\x48\x86\xf7\x0d\x01\x07"
#define PKCS9 "\x2a\x86\x48\x86\xf7\x0d\x01\x09"
#define NIST_HASH "\x60\x86\x48\x01\x65\x03\x04\x02"
static int same(der a,der b) { return a.n==b.n && (!a.n || !memcmp(a.p,b.p,a.n)); }
static int tag(der d,unsigned type) { return d.n && d.p[0]==type; }
static int take(der *input,unsigned type,der *body,der *encoded) {
  const unsigned char *p=input->p;
  size_t at=2,n;
  if(input->n<2 || p[0]!=type || (type&31)==31) return 0;
  n=p[1];
  if(n&128) {
    unsigned octets=(unsigned)n&127;
    if(!octets || octets>sizeof(size_t) || octets>input->n-at || !p[at]) return 0;
    n=0;
    while(octets--) n=(n<<8)|p[at++];
    if(n<128) return 0;
  }
  if(n>input->n-at) return 0;
  if(body) *body=(der){p+at,n};
  if(encoded) *encoded=(der){p,at+n};
  input->p+=at+n;input->n-=at+n;
  return 1;
}
static int read_value(der *input,unsigned type,der *body) { return take(input,type,body,NULL); }
static int integer(der *input,der *number) {
  if(!read_value(input,2,number) || !number->n || (number->p[0]&128)) return 0;
  if(number->n>1 && !number->p[0]) {
    if(!(number->p[1]&128)) return 0;
    number->p++;number->n--;
  }
  return 1;
}
static int version_one(der *input) {
  der v;
  return integer(input,&v) && v.n==1 && v.p[0]==1;
}
static int algorithm(der *input,der *oid) {
  der seq,param;
  return read_value(input,0x30,&seq) && read_value(&seq,6,oid) && oid->n &&
    (!seq.n || (read_value(&seq,5,&param) && !param.n && !seq.n));
}
static mbedtls_md_type_t digest_type(der oid) {
  if(same(oid,DER_BYTES(NIST_HASH "\x01"))) return MBEDTLS_MD_SHA256;
  if(same(oid,DER_BYTES(NIST_HASH "\x02"))) return MBEDTLS_MD_SHA384;
  if(same(oid,DER_BYTES(NIST_HASH "\x03"))) return MBEDTLS_MD_SHA512;
  return MBEDTLS_MD_NONE;
}
static int rsa_algorithm(der oid,mbedtls_md_type_t md) {
  return same(oid,DER_BYTES(PKCS1 "\x01")) ||
    (md==MBEDTLS_MD_SHA256 && same(oid,DER_BYTES(PKCS1 "\x0b"))) ||
    (md==MBEDTLS_MD_SHA384 && same(oid,DER_BYTES(PKCS1 "\x0c"))) ||
    (md==MBEDTLS_MD_SHA512 && same(oid,DER_BYTES(PKCS1 "\x0d")));
}
/* RFC 4055 / RFC 4056. Only MGF1 with the content digest is
   accepted. Verify the declared salt size, including its default. */
static int signature_algorithm(der *input,mbedtls_md_type_t type,int *salt) {
  der seq,oid,params,explicit_value,mgf,hash,len;
  *salt=-1;
  if(!read_value(input,0x30,&seq) || !read_value(&seq,6,&oid)) return 0;
  if(!same(oid,DER_BYTES(PKCS1 "\x0a")))
    return rsa_algorithm(oid,type) && (!seq.n || (read_value(&seq,5,&params) && !params.n && !seq.n));
  if(!read_value(&seq,0x30,&params) || seq.n ||
     !read_value(&params,0xa0,&explicit_value) || !algorithm(&explicit_value,&hash) || explicit_value.n ||
     digest_type(hash)!=type || !read_value(&params,0xa1,&explicit_value) ||
     !read_value(&explicit_value,0x30,&mgf) || explicit_value.n ||
     !read_value(&mgf,6,&oid) || !same(oid,DER_BYTES(PKCS1 "\x08")) ||
     !algorithm(&mgf,&hash) || mgf.n || digest_type(hash)!=type) return 0;
  *salt=20;
  if(tag(params,0xa2)) {
    if(!read_value(&params,0xa2,&explicit_value) || !integer(&explicit_value,&len) ||
       explicit_value.n || len.n>2) return 0;
    *salt=len.n==1 ? len.p[0] : (int)len.p[0]*256+len.p[1];
    if(*salt>1024) return 0;
  }
  if(tag(params,0xa3) && (!read_value(&params,0xa3,&explicit_value) ||
      !version_one(&explicit_value) || explicit_value.n)) return 0;
  return !params.n;
}
static int digest_pair(const mbedtls_md_info_t *md,der first,der second,unsigned char *out) {
  mbedtls_md_context_t context;
  mbedtls_md_init(&context);
  int ok=!mbedtls_md_setup(&context,md,0) && !mbedtls_md_starts(&context) &&
    !mbedtls_md_update(&context,first.p,first.n) && !mbedtls_md_update(&context,second.p,second.n) &&
    !mbedtls_md_finish(&context,out);
  mbedtls_md_free(&context);
  return ok;
}
/* Choose exactly one signer by the issuer Name and unsigned serial.
   Retain the full DER certificate for the caller's fingerprint policy. */
static int signer_certificate(der certificates,der sid,der *cert,der *spki) {
  der issuer,serial;
  unsigned count=0,matches=0;
  if(!take(&sid,0x30,NULL,&issuer) || !integer(&sid,&serial) || sid.n) return 0;
  while(certificates.n) {
    der encoded,certificate,tbs,name,id,key;
    if(++count>32 || !take(&certificates,0x30,&certificate,&encoded) ||
       !read_value(&certificate,0x30,&tbs) || !read_value(&certificate,0x30,NULL) ||
       !read_value(&certificate,3,NULL) || certificate.n) return 0;
    if(tag(tbs,0xa0) && !read_value(&tbs,0xa0,NULL)) return 0;
    if(!integer(&tbs,&id) || !read_value(&tbs,0x30,NULL) || !take(&tbs,0x30,NULL,&name) ||
       !read_value(&tbs,0x30,NULL) || !read_value(&tbs,0x30,NULL) || !read_value(&tbs,0x30,&key)) return 0;
    if(same(name,issuer) && same(id,serial)) { *cert=encoded;*spki=key;matches++; }
  }
  return matches==1;
}
/* Signed attributes use a DER SET OF for hashing. Neither the message
   digest nor the content type may be omitted, duplicated or multi-valued. */
static int attributes(der input,der sid,der *digest,der *binding) {
  der prev={0},seen[64];
  unsigned count=0,typed=0;
  while(input.n) {
    der attr,encoded,oid,set,val;
    if(count==64 || !take(&input,0x30,&attr,&encoded) || !read_value(&attr,6,&oid) ||
       !oid.n || oid.n>128 || !read_value(&attr,0x31,&set) || !set.n || attr.n) return 0;
    if(prev.n) {
      int order=memcmp(prev.p,encoded.p,prev.n<encoded.n ? prev.n : encoded.n);
      if(order>0 || (!order && prev.n>=encoded.n)) return 0;
    }
    prev=encoded;
    for(unsigned i=0;i<count;i++) if(same(oid,seen[i])) return 0;
    seen[count++]=oid;
    if(same(oid,DER_BYTES(PKCS9 "\x03"))) {
      if(!read_value(&set,6,&val) || set.n || !same(val,DER_BYTES(PKCS7 "\x01"))) return 0;
      typed=1;
    } else if(same(oid,DER_BYTES(PKCS9 "\x04"))) {
      if(!read_value(&set,4,digest) || set.n) return 0;
    } else if(same(oid,DER_BYTES(PKCS9 "\x10\x02\x2f"))) {
      /* ESS signingCertificateV2, RFC 5035. Bind the first digest to the
         selected certificate. Only the default SHA-256 is supported. */
      der seq,certs,entry;
      if(!read_value(&set,0x30,&seq) || set.n || !read_value(&seq,0x30,&certs) ||
         !read_value(&certs,0x30,&entry)) return 0;
      if(tag(entry,0x30) && (!algorithm(&entry,&val) || digest_type(val)!=MBEDTLS_MD_SHA256)) return 0;
      if(!read_value(&entry,4,binding) || binding->n!=32) return 0;
      if(entry.n) {
        der ref,names,name,serial,issuer,id;
        if(!read_value(&entry,0x30,&ref) || entry.n || !read_value(&ref,0x30,&names) ||
           !read_value(&names,0xa4,&name) || names.n || !integer(&ref,&serial) || ref.n ||
           !take(&sid,0x30,NULL,&issuer) || !integer(&sid,&id) || sid.n ||
           !same(name,issuer) || !same(id,serial)) return 0;
      }
    }
  }
  return typed && digest->n;
}

static exr_pdf_signature_state cms_integrity(der input,der left,der right,int cades,exr_pdf_signature_check *result) {
  der ci,wrapper,body,oid,algs,alg,encap,certs,signers,signer,sid,attrs,encoded={0},signature;
  der hash={0},binding={0},cert={0},key={0},bits,rsa,n,exponent,version;
  unsigned char digest[MBEDTLS_MD_MAX_SIZE];
  if(!read_value(&input,0x30,&ci)) return EXR_PDF_SIG_MALFORMED;
  for(size_t i=0;i<input.n;i++) if(input.p[i]) return EXR_PDF_SIG_MALFORMED;
  if(!read_value(&ci,6,&oid) || !same(oid,DER_BYTES(PKCS7 "\x02")) ||
     !read_value(&ci,0xa0,&wrapper) || ci.n || !read_value(&wrapper,0x30,&body) || wrapper.n)
    return EXR_PDF_SIG_MALFORMED;
  if(!integer(&body,&version) || version.n!=1 || !version.p[0] || version.p[0]>5)
    return EXR_PDF_SIG_MALFORMED;
  if(version.p[0]!=1) return EXR_PDF_SIG_UNSUPPORTED;
  if(!read_value(&body,0x31,&algs) || !algorithm(&algs,&alg) || algs.n ||
     !read_value(&body,0x30,&encap) || !read_value(&encap,6,&oid) ||
     !same(oid,DER_BYTES(PKCS7 "\x01")) || encap.n || !read_value(&body,0xa0,&certs))
    return EXR_PDF_SIG_MALFORMED;
  if(tag(body,0xa1) && !read_value(&body,0xa1,NULL)) return EXR_PDF_SIG_MALFORMED;
  if(!read_value(&body,0x31,&signers) || body.n || !read_value(&signers,0x30,&signer))
    return EXR_PDF_SIG_MALFORMED;
  if(signers.n) return EXR_PDF_SIG_UNSUPPORTED;
  if(!integer(&signer,&version) || version.n!=1 || (version.p[0]!=1 && version.p[0]!=3))
    return EXR_PDF_SIG_MALFORMED;
  if(version.p[0]!=1) return EXR_PDF_SIG_UNSUPPORTED;
  if(!read_value(&signer,0x30,&sid) || !algorithm(&signer,&oid) || !same(alg,oid) ||
     !signer_certificate(certs,sid,&cert,&key)) return EXR_PDF_SIG_MALFORMED;
  mbedtls_md_type_t type=digest_type(alg);
  const mbedtls_md_info_t *md=mbedtls_md_info_from_type(type);
  if(type==MBEDTLS_MD_NONE || !md) return EXR_PDF_SIG_UNSUPPORTED;
  unsigned size=mbedtls_md_get_size(md);
  result->digest_bits=size*8;
  if(tag(signer,0xa0) && (!take(&signer,0xa0,&attrs,&encoded) ||
     !attributes(attrs,sid,&hash,&binding) || hash.n!=size)) return EXR_PDF_SIG_MALFORMED;
  if(cades && !binding.n) return EXR_PDF_SIG_UNSUPPORTED;
  int salt;
  if(!signature_algorithm(&signer,type,&salt)) return EXR_PDF_SIG_UNSUPPORTED;
  result->pss=salt>=0;
  if(!read_value(&signer,4,&signature) || (signer.n && !read_value(&signer,0xa1,NULL)) || signer.n)
    return EXR_PDF_SIG_MALFORMED;
  if(!algorithm(&key,&oid) || !same(oid,DER_BYTES(PKCS1 "\x01"))) return EXR_PDF_SIG_UNSUPPORTED;
  if(!read_value(&key,3,&bits) || key.n || !bits.n || *bits.p) return EXR_PDF_SIG_MALFORMED;
  bits.p++;bits.n--;
  if(!read_value(&bits,0x30,&rsa) || bits.n || !integer(&rsa,&n) || !integer(&rsa,&exponent) || rsa.n)
    return EXR_PDF_SIG_MALFORMED;
  if(n.n<256 || n.n>1024 || (n.n==256 && !(n.p[0]&128)) || exponent.n>4)
    return EXR_PDF_SIG_UNSUPPORTED;
  if(signature.n!=n.n) return EXR_PDF_SIG_MALFORMED;
  result->rsa_bits=(unsigned)n.n*8;
  for(unsigned most=n.p[0];most && most<128;most<<=1) result->rsa_bits--;
  if(mbedtls_sha256(cert.p,cert.n,result->certificate_sha256,0)) return EXR_PDF_SIG_INVALID;
  result->has_certificate=1;
  if(binding.n && memcmp(binding.p,result->certificate_sha256,32)) return EXR_PDF_SIG_INVALID;
  if(!digest_pair(md,left,right,digest)) return EXR_PDF_SIG_INVALID;
  if(encoded.n) {
    if(memcmp(digest,hash.p,size)) return EXR_PDF_SIG_DIGEST_MISMATCH;
    /* RFC 5652 5.4: replace the implicit [0] tag, preserving length
       octets and the complete signed attribute encoding. */
    encoded.p++;encoded.n--;
    if(!digest_pair(md,DER_BYTES("\x31"),encoded,digest)) return EXR_PDF_SIG_INVALID;
  }
  mbedtls_rsa_context context;
  mbedtls_rsa_init(&context);
  int ok=!mbedtls_rsa_import_raw(&context,n.p,n.n,NULL,0,NULL,0,NULL,0,exponent.p,exponent.n) &&
         !mbedtls_rsa_complete(&context) && !mbedtls_rsa_check_pubkey(&context) &&
         mbedtls_rsa_get_len(&context)==signature.n &&
         !(salt<0 ? mbedtls_rsa_rsassa_pkcs1_v15_verify(&context,type,size,digest,signature.p) :
           mbedtls_rsa_rsassa_pss_verify_ext(&context,type,size,digest,type,salt,signature.p));
  mbedtls_rsa_free(&context);
  return ok ? EXR_PDF_SIG_VALID : EXR_PDF_SIG_INVALID;
}
#endif

exr_status exr_pdf_check_cms(const void *input,size_t size,const exr_pdf_signature_info *item,
                              const unsigned char *contents,exr_pdf_signature_check *result,exr_error *e) {
  if(!item->has_value) result->state=EXR_PDF_SIG_UNSIGNED;
  else if(!item->covers_document) result->state=EXR_PDF_SIG_BAD_COVERAGE;
  else if(item->contents_size>4u*1024*1024) return exr_fail(e,EXR_LIMIT,"PDF signature exceeds 4 MiB");
  else {
    result->state=EXR_PDF_SIG_UNSUPPORTED;
#ifdef EXR_ENABLE_PDF_CRYPTO
    const unsigned char *data=input;
    const uint64_t *r=item->byte_range;
    int cades=item->sub_filter && !strcmp(item->sub_filter,"ETSI.CAdES.detached");
    if(cades || (item->sub_filter && !strcmp(item->sub_filter,"adbe.pkcs7.detached"))) {
      if(!contents || r[0] || r[1]>=r[2] || r[2]>size || r[3]!=size-r[2]) {
        result->state=EXR_PDF_SIG_BAD_COVERAGE;
      } else {
        der cms={contents,item->contents_size},left={data,(size_t)r[1]},right={data+(size_t)r[2],(size_t)r[3]};
        result->state=cms_integrity(cms,left,right,cades,result);
      }
    }
#else
    (void)input;(void)size;(void)contents;
#endif
  }
  return exr_fail(e,EXR_OK,"");
}
