// The wire shapes are the generated ones (`openapi.json`, R5 S2 B4/B5); nothing is copied by hand.
// Spans in `FormulaCheckResponse` (`refs[].start/end`, `error.start/end`) are UTF-16 offsets into the checked text, leading `=` included,
// which is what `String.prototype.slice` takes.
import type { FormulaCheckRequest, FormulaCheckResponse } from "@/api/generated/model";

export type { FormulaCheckRequest, FormulaCheckResponse, FunctionDoc } from "@/api/generated/model";

export type FormulaCheckFn = (req: FormulaCheckRequest) => Promise<FormulaCheckResponse>;
