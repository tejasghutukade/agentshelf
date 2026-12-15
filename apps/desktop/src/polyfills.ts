// Polyfills for older WebKit. On macOS 13 the system webview predates some
// ES2024 features that pdf.js 6 relies on (Promise.withResolvers first of all),
// so without these the page view fails with "undefined is not a function".
// Loaded first in the page and in the pdf.js worker (see pdf-worker.ts).
/* eslint-disable @typescript-eslint/no-explicit-any */

const P = Promise as any;
if (typeof P.withResolvers !== "function") {
  P.withResolvers = function withResolvers<T>() {
    let resolve!: (value: T | PromiseLike<T>) => void;
    let reject!: (reason?: unknown) => void;
    const promise = new Promise<T>((res, rej) => {
      resolve = res;
      reject = rej;
    });
    return { promise, resolve, reject };
  };
}

const O = Object as any;
if (typeof O.groupBy !== "function") {
  O.groupBy = function groupBy<T>(items: Iterable<T>, key: (item: T, i: number) => PropertyKey) {
    const out: Record<PropertyKey, T[]> = Object.create(null);
    let i = 0;
    for (const item of items) (out[key(item, i++)] ??= []).push(item);
    return out;
  };
}

const M = Map as any;
if (typeof M.groupBy !== "function") {
  M.groupBy = function groupBy<T, K>(items: Iterable<T>, key: (item: T, i: number) => K) {
    const out = new Map<K, T[]>();
    let i = 0;
    for (const item of items) {
      const k = key(item, i++);
      const list = out.get(k);
      if (list) list.push(item);
      else out.set(k, [item]);
    }
    return out;
  };
}

const RS = (globalThis as any).ReadableStream;
if (RS && !RS.prototype[Symbol.asyncIterator]) {
  RS.prototype[Symbol.asyncIterator] = async function* () {
    const reader = this.getReader();
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) return;
        yield value;
      }
    } finally {
      reader.releaseLock();
    }
  };
}

const AB = ArrayBuffer.prototype as any;
for (const name of ["transfer", "transferToFixedLength"]) {
  if (typeof AB[name] !== "function") {
    AB[name] = function (this: ArrayBuffer, length: number = this.byteLength) {
      const out = new ArrayBuffer(length);
      new Uint8Array(out).set(new Uint8Array(this, 0, Math.min(length, this.byteLength)));
      return out;
    };
  }
}

export {};
