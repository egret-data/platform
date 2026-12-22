import * as React from "react"
import * as ProgressPrimitive from "@radix-ui/react-progress"
import { cn } from "@/lib/utils"

/**
 * A determinate bar fills to `value` (0–100). With no `value` (`null` or `undefined`) the bar is indeterminate:
 * Radix leaves `aria-valuenow` off and the indicator is a fixed-width segment that slides across, never a
 * 0-width (empty) fill.
 */
const Progress = React.forwardRef<
  React.ElementRef<typeof ProgressPrimitive.Root>,
  React.ComponentPropsWithoutRef<typeof ProgressPrimitive.Root>
>(({ className, value, ...props }, ref) => {
  const indeterminate = value === null || value === undefined
  return (
    <ProgressPrimitive.Root
      ref={ref}
      value={indeterminate ? null : value}
      className={cn("relative h-4 w-full overflow-hidden rounded-full bg-secondary", className)}
      {...props}
    >
      {indeterminate ? (
        <ProgressPrimitive.Indicator
          data-testid="progress-indicator"
          className="progress-indeterminate h-full w-2/5 rounded-full bg-primary"
        />
      ) : (
        <ProgressPrimitive.Indicator
          data-testid="progress-indicator"
          className="h-full w-full flex-1 bg-primary transition-all"
          style={{ transform: "translateX(-" + (100 - value) + "%)" }}
        />
      )}
    </ProgressPrimitive.Root>
  )
})
Progress.displayName = ProgressPrimitive.Root.displayName

export { Progress }
