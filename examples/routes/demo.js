import { fmt } from "demo";

/**
 * 脱敏样例：只用来验证四道门的取数口径，不含任何业务标识。
 *
 * @param {Object} req 请求
 * @param {string} req.id 主键
 * @returns {Promise<Object>} 结果
 */
export async function main(req) {
  debug(fmt(req.id));
  const row = await load(req.id);
  const detail = await gql(
    `query Detail($id: ID!) {
  item(id: $id) {
    id
    name
  }
}`,
    { id: req.id },
  );
  return { row, detail };
}