// SPDX-License-Identifier: MIT
#include "json.hpp"
#include "../include/exreader2/client_core.h"
#include <cctype>
#include <limits>

namespace exreader2::json {
namespace {
constexpr int kMaxDepth = 32;
constexpr size_t kMaxInputBytes = 16u * 1024u * 1024u;

void appendCodePoint(std::string &out, uint32_t cp) {
  if (cp <= 0x7fu) {
    out.push_back(static_cast<char>(cp));
  } else if (cp <= 0x7ffu) {
    out.push_back(static_cast<char>(0xc0u | (cp >> 6)));
    out.push_back(static_cast<char>(0x80u | (cp & 0x3fu)));
  } else if (cp <= 0xffffu) {
    out.push_back(static_cast<char>(0xe0u | (cp >> 12)));
    out.push_back(static_cast<char>(0x80u | ((cp >> 6) & 0x3fu)));
    out.push_back(static_cast<char>(0x80u | (cp & 0x3fu)));
  } else {
    out.push_back(static_cast<char>(0xf0u | (cp >> 18)));
    out.push_back(static_cast<char>(0x80u | ((cp >> 12) & 0x3fu)));
    out.push_back(static_cast<char>(0x80u | ((cp >> 6) & 0x3fu)));
    out.push_back(static_cast<char>(0x80u | (cp & 0x3fu)));
  }
}

class Parser {
 public:
  explicit Parser(const std::string &text) : text_(text) {}

  bool run(Value &out, std::string *error) {
    if (text_.size() > kMaxInputBytes) return fail(error, "JSON exceeds size limit");
    if (text_.size() >= 3 && static_cast<unsigned char>(text_[0]) == 0xef &&
        static_cast<unsigned char>(text_[1]) == 0xbb &&
        static_cast<unsigned char>(text_[2]) == 0xbf) {
      pos_ = 3;
    }
    if (!value(out, 0)) return fail(error, error_.empty() ? "invalid JSON" : error_);
    skip();
    if (pos_ != text_.size()) return fail(error, "trailing data after JSON value");
    return true;
  }

 private:
  const std::string &text_;
  size_t pos_ = 0;
  std::string error_;

  bool fail(std::string *error, const std::string &message) {
    if (error) *error = message;
    return false;
  }
  bool bad(const std::string &message) {
    if (error_.empty()) error_ = message;
    return false;
  }
  void skip() {
    while (pos_ < text_.size()) {
      char c = text_[pos_];
      if (c == ' ' || c == '\t' || c == '\r' || c == '\n') {
        ++pos_;
      } else {
        break;
      }
    }
  }
  bool literal(const char *word) {
    size_t n = 0;
    while (word[n]) ++n;
    if (text_.compare(pos_, n, word) != 0) return false;
    pos_ += n;
    return true;
  }
  bool hex4(uint32_t &out) {
    if (pos_ + 4 > text_.size()) return bad("truncated unicode escape");
    uint32_t value = 0;
    for (int i = 0; i < 4; ++i) {
      char c = text_[pos_++];
      value <<= 4;
      if (c >= '0' && c <= '9') value |= static_cast<uint32_t>(c - '0');
      else if (c >= 'a' && c <= 'f') value |= static_cast<uint32_t>(c - 'a' + 10);
      else if (c >= 'A' && c <= 'F') value |= static_cast<uint32_t>(c - 'A' + 10);
      else return bad("invalid unicode escape");
    }
    out = value;
    return true;
  }
  bool string(std::string &out) {
    if (pos_ >= text_.size() || text_[pos_] != '"') return bad("expected string");
    ++pos_;
    out.clear();
    while (pos_ < text_.size()) {
      unsigned char c = static_cast<unsigned char>(text_[pos_++]);
      if (c == '"') return isValidUtf8(out) ? true : bad("invalid UTF-8 in JSON string");
      if (c < 0x20u) return bad("unescaped control character");
      if (c == '\\') {
        if (pos_ >= text_.size()) return bad("truncated escape");
        char e = text_[pos_++];
        switch (e) {
          case '"': out.push_back('"'); break;
          case '\\': out.push_back('\\'); break;
          case '/': out.push_back('/'); break;
          case 'b': out.push_back('\b'); break;
          case 'f': out.push_back('\f'); break;
          case 'n': out.push_back('\n'); break;
          case 'r': out.push_back('\r'); break;
          case 't': out.push_back('\t'); break;
          case 'u': {
            uint32_t cp = 0;
            if (!hex4(cp)) return false;
            if (cp >= 0xd800u && cp <= 0xdbffu) {
              if (pos_ + 2 > text_.size() || text_[pos_] != '\\' || text_[pos_ + 1] != 'u')
                return bad("unpaired high surrogate");
              pos_ += 2;
              uint32_t low = 0;
              if (!hex4(low) || low < 0xdc00u || low > 0xdfffu) return bad("invalid low surrogate");
              cp = 0x10000u + (((cp - 0xd800u) << 10) | (low - 0xdc00u));
            } else if (cp >= 0xdc00u && cp <= 0xdfffu) {
              return bad("unexpected low surrogate");
            } else if (cp == 0) {
              return bad("NUL in JSON string");
            }
            appendCodePoint(out, cp);
            break;
          }
          default: return bad("invalid escape");
        }
      } else {
        out.push_back(static_cast<char>(c));
      }
    }
    return bad("unterminated string");
  }
  bool number(int64_t &out) {
    size_t start = pos_;
    bool negative = false;
    if (pos_ < text_.size() && text_[pos_] == '-') {
      negative = true;
      ++pos_;
    }
    if (pos_ >= text_.size()) return bad("invalid integer");
    if (text_[pos_] == '0') {
      ++pos_;
      if (pos_ < text_.size() && std::isdigit(static_cast<unsigned char>(text_[pos_])))
        return bad("leading zero in integer");
    } else if (text_[pos_] >= '1' && text_[pos_] <= '9') {
      while (pos_ < text_.size() && std::isdigit(static_cast<unsigned char>(text_[pos_]))) ++pos_;
    } else {
      return bad("invalid integer");
    }
    if (pos_ < text_.size() && (text_[pos_] == '.' || text_[pos_] == 'e' || text_[pos_] == 'E'))
      return bad("non-integer JSON number is not supported in state files");
    std::string token = text_.substr(start, pos_ - start);
    try {
      size_t used = 0;
      long long value = std::stoll(token, &used, 10);
      if (used != token.size()) return bad("invalid integer");
      out = static_cast<int64_t>(value);
    } catch (...) {
      return bad("integer out of range");
    }
    (void)negative;
    return true;
  }
  bool value(Value &out, int depth) {
    if (depth > kMaxDepth) return bad("JSON nesting too deep");
    skip();
    if (pos_ >= text_.size()) return bad("unexpected end of JSON");
    char c = text_[pos_];
    if (c == 'n') {
      if (!literal("null")) return bad("invalid literal");
      out = Value::null();
      return true;
    }
    if (c == 't') {
      if (!literal("true")) return bad("invalid literal");
      out = Value::makeBool(true);
      return true;
    }
    if (c == 'f') {
      if (!literal("false")) return bad("invalid literal");
      out = Value::makeBool(false);
      return true;
    }
    if (c == '"') {
      std::string text;
      if (!string(text)) return false;
      out = Value::makeString(std::move(text));
      return true;
    }
    if (c == '-' || (c >= '0' && c <= '9')) {
      int64_t integer = 0;
      if (!number(integer)) return false;
      out = Value::makeInt(integer);
      return true;
    }
    if (c == '[') {
      ++pos_;
      out = Value::makeArray();
      skip();
      if (pos_ < text_.size() && text_[pos_] == ']') {
        ++pos_;
        return true;
      }
      while (true) {
        Value element;
        if (!value(element, depth + 1)) return false;
        if (out.array.size() >= 200000) return bad("JSON array too large");
        out.array.push_back(std::move(element));
        skip();
        if (pos_ >= text_.size()) return bad("unterminated array");
        if (text_[pos_] == ']') {
          ++pos_;
          return true;
        }
        if (text_[pos_] != ',') return bad("expected comma in array");
        ++pos_;
      }
    }
    if (c == '{') {
      ++pos_;
      out = Value::makeObject();
      skip();
      if (pos_ < text_.size() && text_[pos_] == '}') {
        ++pos_;
        return true;
      }
      while (true) {
        skip();
        std::string key;
        if (!string(key)) return false;
        if (out.find(key)) return bad("duplicate JSON key");
        skip();
        if (pos_ >= text_.size() || text_[pos_] != ':') return bad("expected colon");
        ++pos_;
        Value element;
        if (!value(element, depth + 1)) return false;
        if (out.object.size() >= 200000) return bad("JSON object too large");
        out.object.emplace_back(std::move(key), std::move(element));
        skip();
        if (pos_ >= text_.size()) return bad("unterminated object");
        if (text_[pos_] == '}') {
          ++pos_;
          return true;
        }
        if (text_[pos_] != ',') return bad("expected comma in object");
        ++pos_;
      }
    }
    return bad("unexpected character in JSON");
  }
};

void indent(std::string &out, int level) {
  out.append(static_cast<size_t>(level) * 2, ' ');
}

void write(std::string &out, const Value &value, bool pretty, int level) {
  switch (value.type) {
    case Value::Type::Null: out += "null"; break;
    case Value::Type::Bool: out += value.boolean ? "true" : "false"; break;
    case Value::Type::Int: out += std::to_string(value.integer); break;
    case Value::Type::String: out.push_back('"'); out += escape(value.string); out.push_back('"'); break;
    case Value::Type::Array: {
      out.push_back('[');
      for (size_t i = 0; i < value.array.size(); ++i) {
        if (i) out.push_back(',');
        if (pretty) {
          out.push_back('\n');
          indent(out, level + 1);
        }
        write(out, value.array[i], pretty, level + 1);
      }
      if (pretty && !value.array.empty()) {
        out.push_back('\n');
        indent(out, level);
      }
      out.push_back(']');
      break;
    }
    case Value::Type::Object: {
      out.push_back('{');
      for (size_t i = 0; i < value.object.size(); ++i) {
        if (i) out.push_back(',');
        if (pretty) {
          out.push_back('\n');
          indent(out, level + 1);
        }
        out.push_back('"');
        out += escape(value.object[i].first);
        out.push_back('"');
        out += pretty ? ": " : ":";
        write(out, value.object[i].second, pretty, level + 1);
      }
      if (pretty && !value.object.empty()) {
        out.push_back('\n');
        indent(out, level);
      }
      out.push_back('}');
      break;
    }
  }
}
} // namespace

const Value *Value::find(const std::string &key) const {
  if (type != Type::Object) return nullptr;
  for (const auto &entry : object) {
    if (entry.first == key) return &entry.second;
  }
  return nullptr;
}

int64_t Value::intOr(int64_t fallback) const {
  return type == Type::Int ? integer : fallback;
}
bool Value::boolOr(bool fallback) const {
  return type == Type::Bool ? boolean : fallback;
}
std::string Value::stringOr(const std::string &fallback) const {
  return type == Type::String ? string : fallback;
}
const std::vector<Value> &Value::arrayOrEmpty() const {
  static const std::vector<Value> empty;
  return type == Type::Array ? array : empty;
}

bool parse(const std::string &input, Value &out, std::string *error) {
  Parser parser(input);
  return parser.run(out, error);
}

std::string escape(const std::string &value) {
  static const char hex[] = "0123456789abcdef";
  std::string out;
  out.reserve(value.size() + 8);
  for (unsigned char c : value) {
    switch (c) {
      case '"': out += "\\\""; break;
      case '\\': out += "\\\\"; break;
      case '\b': out += "\\b"; break;
      case '\f': out += "\\f"; break;
      case '\n': out += "\\n"; break;
      case '\r': out += "\\r"; break;
      case '\t': out += "\\t"; break;
      default:
        if (c < 0x20u) {
          out += "\\u00";
          out.push_back(hex[c >> 4]);
          out.push_back(hex[c & 15]);
        } else {
          out.push_back(static_cast<char>(c));
        }
    }
  }
  return out;
}

std::string stringify(const Value &value, bool pretty) {
  std::string out;
  write(out, value, pretty, 0);
  if (pretty) out.push_back('\n');
  return out;
}
} // namespace exreader2::json
