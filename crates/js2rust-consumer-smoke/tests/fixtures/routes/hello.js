import { double, tag } from "../js/util.js";

export async function main(n) {
  const got = await add(n, 1);
  return double(got) + tag.length;
}
