/** `aria-invalid` and the sentence a control points at, when it has an issue. */
export const invalidProps = (id: string, message: string | undefined) =>
  message ? { "aria-invalid": true, "aria-describedby": `${id}-issue` } : {};
