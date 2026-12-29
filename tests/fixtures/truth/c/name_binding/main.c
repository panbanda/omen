#include "calc.h"

static int helper(void) {
  return 1;
}

int comment(int value) {
  return scale(value /* the value */, 2);
}

int local_pointer(int (*values[])(void)) {
  int (*helper)(void) = values[0];
  return helper();
}

int main(void) {
  return helper();
}
