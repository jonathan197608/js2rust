// 中文文件名（真语料里有 7 个这种 routes）：验证生成期结构名对非 ASCII 路径的处理，
// 以及宏展开出来的标识符能被 rustc 接受。行为与 hello.js 无关，只回一个常数。
export function main() {
  return 63;
}
