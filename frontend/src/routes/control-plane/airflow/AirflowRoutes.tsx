import { Route, Routes } from "react-router-dom";

import { RequirePermission } from "@/auth/guards";
import AirflowInstance from "./AirflowInstance";
import AirflowInstances from "./AirflowInstances";

export default function AirflowRoutes() {
  return (
    <RequirePermission perm="airflow:read">
      <Routes>
        <Route index element={<AirflowInstances />} />
        <Route path=":id" element={<AirflowInstance />} />
      </Routes>
    </RequirePermission>
  );
}
