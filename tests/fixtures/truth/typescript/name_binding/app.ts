import { helper as imported } from "./other.js";

class Store {
  save(): number {
    return 1;
  }
}

function helper(): number {
  return 2;
}

function objectPattern({ helper }: { helper: () => number }): number {
  return helper();
}

function forName(values: (() => number)[]): number {
  for (const helper of values) {
    return helper();
  }
  return 0;
}

function afterBlock(values: (() => number)[]): number {
  for (const helper of values) {
    void helper;
  }
  return helper();
}

function castReceiver(value: unknown): number {
  return (value as Store).save();
}

function typeArguments(): number {
  return generic<number>();
}

function generic<T>(): number {
  return 3;
}

export function run(): number {
  return imported();
}

export { objectPattern, forName, afterBlock, Store, castReceiver, typeArguments };
