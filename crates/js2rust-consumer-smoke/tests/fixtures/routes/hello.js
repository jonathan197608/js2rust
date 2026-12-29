import { double, tag } from "UtilPub";

export async function main(n) {
  const got = await add(n, 1);
  return double(got) + tag.length;
}