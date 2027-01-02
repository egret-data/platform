import { Route, Routes } from "react-router-dom";
import { NotFound } from "@/routes/NotFound";

/** The pages below `/pipelines/:workspace/airflow`. */
export function AirflowRoutes() {
  return (
    <Routes>
      <Route path="*" element={<NotFound />} />
    </Routes>
  );
}

export default AirflowRoutes;
