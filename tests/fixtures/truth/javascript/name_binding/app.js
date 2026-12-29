import { helper as imported } from "./other.js";

class Store {
  save() {
    return 1;
  }
}

function helper() {
  return 2;
}

function objectPattern({ helper }) {
  return helper();
}

function forName(values) {
  for (const helper of values) {
    return helper();
  }
  return 0;
}

function afterBlock(values) {
  for (const helper of values) {
    void helper;
  }
  return helper();
}

export function run() {
  return imported();
}

export { objectPattern, forName, afterBlock, Store };
