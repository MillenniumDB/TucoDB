import binding from "./index.cjs";

export const {
  Database,
  QueryResult,
  Row,
  importFile,
  importFileAsync,
  importStdin,
  importStdinAsync,
  open,
  tensorF32,
  tensorF64,
} = binding;
export default binding;
