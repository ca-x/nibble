import { Button } from '@cloudflare/kumo/components/button'
import { RotateCw } from 'lucide-react'
import { useState } from 'react'
import { usePreferences } from './preferences'
import './about-mascot.css'

// The transparent atlas uses equal cells in two rows, matching this reading order.
const columns = 6
const poses = [
  'mascotReady', 'mascotLaughing', 'mascotStar', 'mascotSleeping', 'mascotCheering', 'mascotWinking',
  'mascotCurious', 'mascotSmiling', 'mascotJumping', 'mascotListening', 'mascotPeeking', 'mascotHugging',
] as const

export function AboutMascot() {
  const { t } = usePreferences()
  const [{ index, animate }, setPose] = useState({ index: 0, animate: false })
  const column = index % columns
  const row = Math.floor(index / columns)

  return <div className="about-mascot">
    <Button type="button" variant="ghost" className="mascot-button" onClick={event => {
      const animate = event.detail > 0
      setPose(previous => ({ index: (previous.index + 1) % poses.length, animate }))
    }}>
      <span className="mascot-art" aria-hidden="true">
        <span key={index} className="mascot-frame" data-reaction={animate || undefined}
          style={{ backgroundPosition: `${column * 100 / (columns - 1)}% ${row * 100}%` }} />
      </span>
      <span className="mascot-action"><RotateCw size={15} aria-hidden="true" />{t('mascotNext')}</span>
    </Button>
    <p className="sr-only" role="status">{t(poses[index])}</p>
  </div>
}
