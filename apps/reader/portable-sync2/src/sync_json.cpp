// SPDX-License-Identifier: MIT
#include "sync_json.hpp"
#include "../include/exreader2/portable_sync.h"
#include <charconv>
#include <cmath>
#include <cstdlib>
#include <limits>
#include <unordered_set>

namespace exreader2::sync::json {
namespace {

constexpr int kMaxDepth = 32;
constexpr size_t kMaxTotalValues = 250000;
constexpr size_t kMaxCollectionSize = 65536;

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
  explicit Parser(const std::string &src) : src_(src) {}

  bool run(Value &out, std::string *error) {
    if (src_.size() >= 3 && static_cast<unsigned char>(src_[0]) == 0xef &&
        static_cast<unsigned char>(src_[1]) == 0xbb &&
        static_cast<unsigned char>(src_[2]) == 0xbf) {
      pos_ = 3;
    }
    if (!parseValue(out, 0)) {
      if (error) *error = err_.empty() ? "invalid JSON" : err_;
      return false;
    }
    skipWs();
    if (pos_ != src_.size()) {
      if (error) *error = "trailing content after JSON root";
      return false;
    }
    return true;
  }

 private:
  const std::string &src_;
  size_t pos_ = 0;
  size_t values_ = 0;
  std::string err_;

  bool fail(const char *msg) {
    if (err_.empty()) err_ = msg;
    return false;
  }

  void skipWs() {
    while (pos_ < src_.size()) {
      char c = src_[pos_];
      if (c == ' ' || c == '\t' || c == '\r' || c == '\n') ++pos_;
      else break;
    }
  }

  bool hex4(uint32_t &out) {
    if (pos_ + 4 > src_.size()) return fail("truncated unicode escape");
    uint32_t v = 0;
    for (int i = 0; i < 4; ++i) {
      char c = src_[pos_++];
      v <<= 4;
      if (c >= '0' && c <= '9') v |= static_cast<uint32_t>(c - '0');
      else if (c >= 'a' && c <= 'f') v |= static_cast<uint32_t>(c - 'a' + 10);
      else if (c >= 'A' && c <= 'F') v |= static_cast<uint32_t>(c - 'A' + 10);
      else return fail("invalid hex escape");
    }
    out = v;
    return true;
  }

  bool parseString(std::string &out) {
    if (pos_ >= src_.size() || src_[pos_] != '"') return fail("expected string");
    ++pos_;
    out.clear();
    while (pos_ < src_.size()) {
      unsigned char c = static_cast<unsigned char>(src_[pos_++]);
      if (c == '"') {
        if (!isValidUtf8Strict(out)) return fail("invalid UTF-8 in JSON string");
        return true;
      }
      if (c < 0x20u) return fail("unescaped control character in string");
      if (c == '\\') {
        if (pos_ >= src_.size()) return fail("truncated escape");
        char e = src_[pos_++];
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
              if (pos_ + 2 > src_.size() || src_[pos_] != '\\' || src_[pos_ + 1] != 'u')
                return fail("unpaired high surrogate");
              pos_ += 2;
              uint32_t low = 0;
              if (!hex4(low) || low < 0xdc00u || low > 0xdfffu)
                return fail("invalid low surrogate");
              cp = 0x10000u + (((cp - 0xd800u) << 10) | (low - 0xdc00u));
            } else if (cp >= 0xdc00u && cp <= 0xdfffu) {
              return fail("unexpected low surrogate");
            } else if (cp == 0) {
              return fail("NUL byte in JSON string");
            }
            appendCodePoint(out, cp);
            break;
          }
          default: return fail("invalid escape sequence");
        }
      } else {
        out.push_back(static_cast<char>(c));
      }
    }
    return fail("unterminated string");
  }

  bool parseNumber(Value &val) {
    size_t start = pos_;
    bool neg = false;
    bool hasFracOrExp = false;
    if (pos_ < src_.size() && src_[pos_] == '-') {
      neg = true;
      ++pos_;
    }
    if (pos_ >= src_.size()) return fail("invalid number");
    if (src_[pos_] == '0') {
      ++pos_;
      if (pos_ < src_.size() && src_[pos_] >= '0' && src_[pos_] <= '9')
        return fail("leading zero in number");
    } else if (src_[pos_] >= '1' && src_[pos_] <= '9') {
      while (pos_ < src_.size() && src_[pos_] >= '0' && src_[pos_] <= '9') ++pos_;
    } else {
      return fail("invalid number");
    }
    if (pos_ < src_.size() && src_[pos_] == '.') {
      hasFracOrExp = true;
      ++pos_;
      if (pos_ >= src_.size() || src_[pos_] < '0' || src_[pos_] > '9')
        return fail("invalid fraction");
      while (pos_ < src_.size() && src_[pos_] >= '0' && src_[pos_] <= '9') ++pos_;
    }
    if (pos_ < src_.size() && (src_[pos_] == 'e' || src_[pos_] == 'E')) {
      hasFracOrExp = true;
      ++pos_;
      if (pos_ < src_.size() && (src_[pos_] == '+' || src_[pos_] == '-')) ++pos_;
      if (pos_ >= src_.size() || src_[pos_] < '0' || src_[pos_] > '9')
        return fail("invalid exponent");
      while (pos_ < src_.size() && src_[pos_] >= '0' && src_[pos_] <= '9') ++pos_;
    }
    const char *begin = src_.data() + start;
    const char *end = src_.data() + pos_;
    val.type = Value::Type::Number;
    val.isNegative = neg;
    val.isInteger = false;
    val.u64 = 0;
    if (!hasFracOrExp && !neg) {
      uint64_t parsed = 0;
      auto res = std::from_chars(begin, end, parsed, 10);
      if (res.ec == std::errc() && res.ptr == end) {
        val.isInteger = true;
        val.u64 = parsed;
        val.number = static_cast<double>(parsed);
        return true;
      }
    }
    // Try locale-independent std::from_chars first; verify finiteness.
    double d = 0.0;
    auto dres = std::from_chars(begin, end, d);
    if (dres.ec == std::errc::result_out_of_range || !std::isfinite(d)) {
      return fail("number out of range");
    }
    if (dres.ec != std::errc() || dres.ptr != end) {
      std::string token(begin, static_cast<size_t>(end - begin));
      char *ep = nullptr;
      d = std::strtod(token.c_str(), &ep);
      if (ep != token.c_str() + token.size() || !std::isfinite(d)) {
        return fail("number out of range");
      }
    }
    val.number = d;
    if (!hasFracOrExp && neg && d == -0.0) {
      val.isNegative = false;
      val.isInteger = true;
      val.u64 = 0;
    }
    return true;
  }

  bool parseValue(Value &val, int depth) {
    if (depth > kMaxDepth) return fail("JSON nesting too deep");
    if (++values_ > kMaxTotalValues) return fail("JSON element count exceeds limit");
    skipWs();
    if (pos_ >= src_.size()) return fail("unexpected end of JSON");
    char c = src_[pos_];
    if (c == 'n') {
      if (src_.compare(pos_, 4, "null") != 0) return fail("invalid literal");
      pos_ += 4;
      val.type = Value::Type::Null;
      return true;
    }
    if (c == 't') {
      if (src_.compare(pos_, 4, "true") != 0) return fail("invalid literal");
      pos_ += 4;
      val.type = Value::Type::Bool;
      val.boolean = true;
      return true;
    }
    if (c == 'f') {
      if (src_.compare(pos_, 5, "false") != 0) return fail("invalid literal");
      pos_ += 5;
      val.type = Value::Type::Bool;
      val.boolean = false;
      return true;
    }
    if (c == '"') {
      val.type = Value::Type::String;
      return parseString(val.str);
    }
    if (c == '-' || (c >= '0' && c <= '9')) {
      return parseNumber(val);
    }
    if (c == '[') {
      ++pos_;
      val.type = Value::Type::Array;
      skipWs();
      if (pos_ < src_.size() && src_[pos_] == ']') {
        ++pos_;
        return true;
      }
      while (true) {
        if (val.arr.size() >= kMaxCollectionSize) return fail("JSON array too large");
        Value elem;
        if (!parseValue(elem, depth + 1)) return false;
        val.arr.push_back(std::move(elem));
        skipWs();
        if (pos_ >= src_.size()) return fail("unterminated array");
        if (src_[pos_] == ']') {
          ++pos_;
          return true;
        }
        if (src_[pos_] != ',') return fail("expected comma in array");
        ++pos_;
      }
    }
    if (c == '{') {
      ++pos_;
      val.type = Value::Type::Object;
      skipWs();
      if (pos_ < src_.size() && src_[pos_] == '}') {
        ++pos_;
        return true;
      }
      std::unordered_set<std::string> seenKeys;
      while (true) {
        if (val.obj.size() >= kMaxCollectionSize) return fail("JSON object too large");
        skipWs();
        std::string key;
        if (!parseString(key)) return false;
        if (!seenKeys.insert(key).second) return fail("duplicate JSON key");
        skipWs();
        if (pos_ >= src_.size() || src_[pos_] != ':') return fail("expected colon in object");
        ++pos_;
        Value elem;
        if (!parseValue(elem, depth + 1)) return false;
        val.obj.emplace_back(std::move(key), std::move(elem));
        skipWs();
        if (pos_ >= src_.size()) return fail("unterminated object");
        if (src_[pos_] == '}') {
          ++pos_;
          return true;
        }
        if (src_[pos_] != ',') return fail("expected comma in object");
        ++pos_;
      }
    }
    return fail("unexpected character in JSON");
  }
};

} // namespace

const Value *Value::get(const std::string &key) const {
  if (type != Type::Object) return nullptr;
  for (const auto &entry : obj) {
    if (entry.first == key) return &entry.second;
  }
  return nullptr;
}

bool Value::asBool(bool fallback) const {
  return type == Type::Bool ? boolean : fallback;
}

std::string Value::asString(const std::string &fallback) const {
  return type == Type::String ? str : fallback;
}

bool Value::toUInt64(uint64_t &out) const {
  if (type != Type::Number) return false;
  if (isInteger) {
    out = u64;
    return true;
  }
  if (!std::isfinite(number) || number < 0.0 ||
      number > static_cast<double>(std::numeric_limits<uint64_t>::max())) {
    return false;
  }
  out = static_cast<uint64_t>(number);
  return true;
}

bool Value::toIntRange(int lo, int hi, int &out) const {
  if (type != Type::Number || !std::isfinite(number)) return false;
  if (isInteger) {
    if (hi < 0) return false;
    if (u64 > static_cast<uint64_t>(hi)) return false;
    int v = static_cast<int>(u64);
    if (v < lo) return false;
    out = v;
    return true;
  }
  if (number < static_cast<double>(lo) || number > static_cast<double>(hi)) return false;
  out = static_cast<int>(number);
  return true;
}

bool Value::toFiniteDouble(double &out) const {
  if (type != Type::Number || !std::isfinite(number)) return false;
  out = number;
  return true;
}

bool parse(const std::string &input, size_t maxBytes, Value &out, std::string *error) {
  out = Value{};
  if (input.empty() || input.size() > maxBytes) {
    if (error) *error = "JSON input is empty or exceeds size limit";
    return false;
  }
  if (!isValidUtf8Strict(input)) {
    if (error) *error = "JSON input contains invalid UTF-8";
    return false;
  }
  Parser parser(input);
  return parser.run(out, error);
}

std::string escape(const std::string &utf8) {
  static constexpr char kHex[] = "0123456789abcdef";
  std::string out;
  out.reserve(utf8.size() + 2);
  out.push_back('"');
  for (unsigned char c : utf8) {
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
          out.push_back(kHex[c >> 4]);
          out.push_back(kHex[c & 15]);
        } else {
          out.push_back(static_cast<char>(c));
        }
    }
  }
  out.push_back('"');
  return out;
}

std::string formatDouble(double value) {
  if (!std::isfinite(value)) return "0";
  if (value == 0.0) return "0";
  char buf[64]{};
  auto res = std::to_chars(buf, buf + sizeof(buf), value, std::chars_format::general, 9);
  if (res.ec == std::errc()) {
    return std::string(buf, static_cast<size_t>(res.ptr - buf));
  }
  return "0";
}

} // namespace exreader2::sync::json
