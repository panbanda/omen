#include <utility>

template <typename T> int pick(T value) {
  return 1;
}

template <> int pick<int>(int value) {
  return 2;
}

template <> int pick<int *>(int *value) {
  return 3;
}

template <typename T> T make() {
  return T();
}

int scale(int value, int factor = 2) {
  return value * factor;
}

int helper() {
  return 4;
}

class Outer {
public:
  static int help() {
    return 5;
  }

  class Inner {
  public:
    int callsOuter() {
      return help();
    }
  };
};

int valueArgument(int value) {
  return pick(value);
}

int pointerArgument(int *value) {
  return pick(value);
}

int typeArguments() {
  return make<int>();
}

int defaultValue(int value) {
  return scale(value /* only one */);
}

int structuredBinding(std::pair<int (*)(), int> values) {
  auto [helper, count] = values;
  return helper();
}

int cast(void *value) {
  return static_cast<Outer *>(value)->help();
}
