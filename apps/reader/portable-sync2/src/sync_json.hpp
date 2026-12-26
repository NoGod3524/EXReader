// SPDX-License-Identifier: MIT
#pragma once
#include <cstdint>
#include <limits>
#include <string>
#include <utility>
#include <vector>

namespace exreader2::sync::json {

struct Value {
  enum class Type { Null, Bool, Number, String, Array, Object };
  Type type = Type::Null;
  bool boolean = false;
  bool isInteger = false;
  bool isNegative = false;
  uint64_t u64 = 0;
  double number = 0.0;
  std::string str;
  std::vector<Value> arr;
  std::vector<std::pair<std::string, Value>> obj;

  const Value *get(const std::string &key) const;
  bool asBool(bool fallback = false) const;
  std::string asString(const std::string &fallback = {}) const;
  bool toUInt64(uint64_t &out) const;
  bool toIntRange(int lo, int hi, int &out) const;
  bool toFiniteDouble(double &out) const;
};

// Strict, bounded RFC 8259 JSON parser supporting finite doubles and exact uint64 integers.
// Rejects invalid UTF-8, NUL bytes, unpaired surrogates, duplicate keys, nesting > 32,
// trailing tokens, and inputs larger than maxBytes.
bool parse(const std::string &input, size_t maxBytes, Value &out, std::string *error = nullptr);
std::string escape(const std::string &utf8);
std::string formatDouble(double value);

} // namespace exreader2::sync::json
