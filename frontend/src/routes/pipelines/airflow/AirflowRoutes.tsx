import { Route, Routes } from "react-router-dom";
import { NotFound } from "@/routes/NotFound";
import { PipelinePage } from "./PipelinePage";

/** The pages below `/pipelines/:workspace/airflow`. */
export function AirflowRoutes() {
  return (
    <Routes>
      <Route path=":envId/pipeline" element={<PipelinePage />} />
      <Route path="*" element={<NotFound />} />
    </Routes>
  );
}

export default AirflowRoutes;
