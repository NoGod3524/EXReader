/* SPDX-License-Identifier: MIT */
#ifndef EXR_OPDS_XML_READER_H
#define EXR_OPDS_XML_READER_H
#include <expat.h>
#include <stddef.h>

/* Shared namespace-aware reader for Atom feeds and OpenSearch descriptions.
   Expat passes the parser to callbacks. XML_GetUserData retrieves the projection. */
static void XMLCALL opds_reject_doctype(void *parser, const char *name, const char *system_id,
                                        const char *public_id, int internal_subset) {
  (void)name; (void)system_id; (void)public_id; (void)internal_subset;
  XML_StopParser((XML_Parser)parser, XML_FALSE);
}
static void XMLCALL opds_reject_entity(void *parser, const char *name, int parameter,
                                       const char *value, int length, const char *base,
                                       const char *system_id, const char *public_id, const char *notation) {
  (void)name; (void)parameter; (void)value; (void)length; (void)base; (void)system_id; (void)public_id; (void)notation;
  XML_StopParser((XML_Parser)parser, XML_FALSE);
}
static XML_Parser opds_xml_begin(void *user, XML_StartElementHandler start, XML_EndElementHandler end,
                                 XML_CharacterDataHandler text, int reject_doctype) {
  XML_Parser p = XML_ParserCreateNS(NULL, '|');
  if (p) {
    XML_SetUserData(p, user);
    XML_UseParserAsHandlerArg(p);
    XML_SetElementHandler(p, start, end);
    XML_SetCharacterDataHandler(p, text);
    XML_SetEntityDeclHandler(p, opds_reject_entity);
    XML_SetParamEntityParsing(p, XML_PARAM_ENTITY_PARSING_NEVER);
    if (reject_doctype) XML_SetStartDoctypeDeclHandler(p, opds_reject_doctype);
  }
  return p;
}
static enum XML_Error opds_xml_read(XML_Parser p, const char *data, size_t size) {
  while (size > 65536) {
    if (XML_Parse(p, data, 65536, XML_FALSE) != XML_STATUS_OK) return XML_GetErrorCode(p);
    data += 65536; size -= 65536;
  }
  if (XML_Parse(p, data ? data : "", (int)size, XML_TRUE) != XML_STATUS_OK) return XML_GetErrorCode(p);
  return XML_ERROR_NONE;
}
#endif
