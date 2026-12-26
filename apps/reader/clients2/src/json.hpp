// SPDX-License-Identifier: MIT
#pragma once
#include <cstdint>
#include <string>
#include <utility>
#include <vector>

namespace exreader2::json {

struct Value {
  enum class Type { Null, Bool, Int, String, Array, Object };
  Type type = Type::Null;
  bool boolean = false;
  int64_t integer = 0;
  std::string string;
  std::vector<Value> array;
  std::vector<std::pair<std::string, Value>> object;

  static Value null() { return Value{}; }
  static Value makeBool(bool value) {
    Value out;
    out.type = Type::Bool;
    out.boolean = value;
    return out;
  }
  static Value makeInt(int64_t value) {
    Value out;
    out.type = Type::Int;
    out.integer = value;
    return out;
  }
  static Value makeString(std::string value) {
    Value out;
    out.type = Type::String;
    out.string = std::move(value);
    return out;
  }
  static Value makeArray(std::vector<Value> value = {}) {
    Value out;
    out.type = Type::Array;
    out.array = std::move(value);
    return out;
  }
  static Value makeObject(std::vector<std::pair<std::string, Value>> value = {}) {
    Value out;
    out.type = Type::Object;
    out.object = std::move(value);
    return out;
  }

  const Value *find(const std::string &key) const;
  int64_t intOr(int64_t fallback) const;
  bool boolOr(bool fallback) const;
  std::string stringOr(const std::string &fallback = {}) const;
  const std::vector<Value> &arrayOrEmpty() const;
};

bool parse(const std::string &input, Value &out, std::string *error = nullptr);
std::string stringify(const Value &value, bool pretty = false);
std::string escape(const std::string &value);

} // namespace exreader2::json
