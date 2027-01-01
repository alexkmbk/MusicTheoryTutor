"""Рисует иконку программы и варианты с книгой.

Запуск: python make_icon.py Bravura.otf папка
Скрипичный ключ взят из шрифта Bravura (лицензия OFL):
https://github.com/steinbergmedia/bravura
"""
import sys
from PIL import Image,ImageDraw,ImageFont,ImageChops
font,out=sys.argv[1:]; N=1024; Q=2; S=N*Q
W=(245,245,245);K=(24,24,37);BL=(137,180,250);GR=(123,194,117);GO=(249,200,90);BG=(38,38,60)
def grad(a,b):
    g=Image.new('RGB',(1,S)); [g.putpixel((0,y),tuple(round(p+(q-p)*y/S) for p,q in zip(a,b))) for y in range(S)]; return g.resize((S,S))
def keyboard(im,x0,y0,x1,y1,n,black,hit,bh=.56,r=36,gap=10,frame=None,bw=.56):
    d=ImageDraw.Draw(im); q=lambda *v:[a*Q for a in v]; w=(x1-x0)/n
    p=14 if frame else 0
    if frame: d.rounded_rectangle(q(x0-p,y0-p,x1+p,y1+p),(r+p)*Q,fill=frame)
    l=Image.new('RGB',(S,S),K); e=ImageDraw.Draw(l)
    for i in range(n): e.rectangle(q(x0+i*w+(gap/2 if i else 0),y0,x0+(i+1)*w-(gap/2 if i<n-1 else 0),y1),fill=GR if i==hit else W)
    for b in black: e.rounded_rectangle(q(x0+b*w-w*bw/2,y0-40,x0+b*w+w*bw/2,y0+(y1-y0)*bh),14*Q,fill=K)
    m=Image.new('L',(S,S)); ImageDraw.Draw(m).rounded_rectangle(q(x0,y0,x1,y1),r*Q,fill=255); im.paste(l,(0,0),m)
def finish(im,r=200):
    m=Image.new('L',(S,S)); ImageDraw.Draw(m).rounded_rectangle((0,0,S-1,S-1),r*Q,fill=255); im=im.convert('RGBA'); im.putalpha(m); return im.resize((N,N),Image.LANCZOS)
dark=lambda:grad((62,62,98),(26,26,40))
def clef(h,st=0):
    f=ImageFont.truetype(font,1000); b=f.getbbox('\ue050',stroke_width=st); m=Image.new('L',(b[2]-b[0],b[3]-b[1])); ImageDraw.Draw(m).text((-b[0],-b[1]),'\ue050',font=f,fill=255,stroke_width=st); k=h*Q/m.height; return m.resize((round(m.width*k),round(h*Q)),Image.LANCZOS)

DB=(52,101,164); NAVY=(30,34,64); PAPER=(250,250,252)
def bez(a,b,c,e,n=200):
    return [tuple((1-u)**3*p+3*(1-u)**2*u*q+3*(1-u)*u*u*r+u**3*z for p,q,r,z in zip(a,b,c,e)) for u in [i/n for i in range(n+1)]]
L,TOP,H=84,548,330   # край страницы, верх у корешка, высота
def edge(y,side,x0=0,x1=1):
    """Линия вдоль страницы от корешка к краю, y от верха страницы."""
    p=bez((512,TOP+y),(430,TOP-105+y),(270,TOP-100+y),(L,TOP-52+y)); p=p[round(x0*200):round(x1*200)+1]
    return p if side<0 else [(1024-x,v) for x,v in p]
def page(side,t=0,ins=0):
    m=Image.new('L',(S,S)); d=ImageDraw.Draw(m); poly=edge(0,side)+edge(H,side)[::-1]; q=[(x*Q,y*Q) for x,y in poly]; d.polygon(q,fill=255)
    if t: d.line(q+q[:2],fill=255,width=round(2*t*Q),joint='curve'); [d.ellipse((x-t*Q,y-t*Q,x+t*Q,y+t*Q),fill=255) for x,y in q]
    return m
def stroke(im,p,w,c):
    d=ImageDraw.Draw(im); q=[(x*Q,y*Q) for x,y in p]; d.line(q,fill=c,width=round(w*Q),joint='curve'); r=w*Q/2
    for x,y in (q[0],q[-1]): d.ellipse((x-r,y-r,x+r,y+r),fill=c)
def book(im,paper,cover,halo,ink,cl,small,notes=False,hw=24):
    for sd in (-1,1): im.paste(halo,(0,0),page(sd,26+hw))
    for sd in (-1,1): im.paste(cover,(0,0),page(sd,26))
    for sd in (-1,1): im.paste(paper,(0,0),page(sd,0))
    stroke(im,[(512,TOP),(512,TOP+H)],20 if small else 12,cover)
    w=30 if small else 15
    if small: ys=(95,185,275); a,b=.2,.82
    else: ys=(70,115,160,205,250) if notes else (75,130,185,240); a,b=.14,(.94 if notes else .86)
    for y in ys: stroke(im,edge(y,1,a,b),w if not notes else (30 if small else 8),ink)
    if small:
        for y in ys: stroke(im,edge(y,-1,a,b),w,cl)
    else:
        m=clef(286,6); im.paste(cl,(round(290*Q-m.width/2),round((TOP-88+H/2)*Q-m.height/2)),m)
    if notes and not small:
        d=ImageDraw.Draw(im)
        for x,line,c,up in ((640,4,GR,True),(752,2,ink,False),(862,1,ink,False)):
            pts=edge(ys[line],1); y=min(pts,key=lambda p:abs(p[0]-x))[1]
            sx=x+27 if up else x-27; ty=y-112 if up else y+112
            d.line((sx*Q,y*Q,sx*Q,ty*Q),fill=c,width=13*Q)
            h=Image.new('L',(90*Q,90*Q)); ImageDraw.Draw(h).ellipse((11*Q,20*Q,79*Q,70*Q),fill=255); h=h.rotate(20,Image.BICUBIC)
            im.paste(c,(round((x-45)*Q),round((y-45)*Q)),h)
def one(sm):
    im=dark(); keyboard(im,150,90,874,700,3 if sm else 5,(1,2) if sm else (1,2,4),1 if sm else 2,gap=18 if sm else 10,bh=.45,bw=.5)
    book(im,PAPER,BL,NAVY,(120,126,160),DB,sm); return finish(im)
def two(sm):
    im=Image.new('RGB',(S,S),K); keyboard(im,0,0,1024,1100,3 if sm else 5,(1,2) if sm else (1,2,4),1 if sm else 2,r=0,gap=18 if sm else 12,bh=.34,bw=.52)
    book(im,BL,NAVY,NAVY,NAVY,NAVY,sm,hw=0); return finish(im)
def cut(im,m):
    """Оставляет рисунок по маске и растягивает его на весь квадрат."""
    im=im.convert('RGBA'); im.putalpha(m); b=m.getbbox(); im=im.crop(b); a=max(im.size); o=Image.new('RGBA',(a,a)); o.paste(im,((a-im.width)//2,(a-im.height)//2)); return o.resize((N,N),Image.LANCZOS)
def three(sm):  # сама иконка: фон прозрачный, тёмный контур отделяет белое от светлой панели
    w=30 if sm else 20; k=(130,90,894,700); im=Image.new('RGB',(S,S),NAVY)
    keyboard(im,*k,3 if sm else 5,(1,2) if sm else (1,2,4),1 if sm else 2,gap=18 if sm else 10,bh=.45,bw=.5)
    book(im,PAPER,GO,NAVY,K if not sm else (120,126,160),K,sm,notes=True,hw=w)
    m=Image.new('L',(S,S)); ImageDraw.Draw(m).rounded_rectangle([v*Q for v in (k[0]-w,k[1]-w,k[2]+w,k[3])],(36+w)*Q,fill=255)
    for sd in (-1,1): m=ImageChops.lighter(m,page(sd,26+w))
    return cut(im,m)
def four(sm):
    im=Image.new('RGB',(S,S),PAPER); n=3 if sm else 5
    keyboard(im,150,90,874,700,n,(1,2) if sm else (1,2,4),-1,frame=DB,gap=22 if sm else 14,bh=.45,bw=.5)
    a=Image.new('L',(S,S)); im2=im.load
    px=Image.new('RGB',(S,S),DB); dk=im.convert('L').point(lambda v:255 if v<60 else 0); im.paste(px,(0,0),dk)
    book(im,PAPER,DB,PAPER,DB,DB,sm); return finish(im)

def tiny():  # 16-24 точки: только крупные пятна, по сетке 16x16
    im=Image.new('RGBA',(N,N)); d=ImageDraw.Draw(im); q=lambda x0,y0,x1,y1,c:d.rectangle((x0*64,y0*64,x1*64-1,y1*64-1),fill=c)
    q(1,0,15,9,NAVY)
    for x,c in ((2,W),(6,GR),(10,W)): q(x,1,x+4,8,c)
    for x in (5,9): q(x,1,x+2,5,K)
    q(0,8,16,16,NAVY); q(1,9,15,15,GO); q(2,10,7,14,PAPER); q(9,10,14,14,PAPER)
    return im
if __name__=='__main__':
    big,sm,ti=three(False),three(True),tiny(); big.resize((512,512),Image.LANCZOS).save(f'{out}/icon.png',optimize=True)
    def at(s): return (ti if s<=24 else sm if s<=48 else big).resize((s,s),Image.LANCZOS if s>24 else Image.BOX)
    sizes=[16,20,24,32,40,48,64,128,256]; im=[at(s) for s in sizes]
    im[-1].save(f'{out}/icon.ico',sizes=[(s,s) for s in sizes],append_images=im[:-1])
    for n,f in (('book-blue-cover',one),('book-blue',two),('book-mono',four)): f(False).resize((512,512),Image.LANCZOS).save(f'{out}/variants/{n}.png',optimize=True)
